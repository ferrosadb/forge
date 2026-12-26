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

const TOOLS:[(&str,&str);7]=[
 ("code_explore","Explore a symbol in the configured Ferrosa snapshot. Omit symbol for status. Returns locations and available tier 2 tools. Load one by exact name via tool_search."),
 ("code_duplicates","Find exact and similar functions in the current Forge snapshot. Review line ranges before refactoring."),
 ("code_index","Explicitly index definitions and call sites under the Forge working directory into configured Ferrosa. Writes metadata, never source bodies. Requires confirm=true."),
 ("code_callers","Find possible direct callers of a symbol with call sites."),
 ("code_callees","Find calls made by a function, with call sites."),
 ("code_impact","Trace possible upstream callers by breadth, with call sites."),
 ("code_path","Find a candidate call path from symbol to target. Verify name matches at the reported sites.")
];

pub fn register(server: &mut McpServer) {
    for (op, desc) in TOOLS {
        let mut props = json!({"symbol":{"type":"string","description":"identifier or qualified path, e.g. parser::parse"},"limit":{"type":"integer","minimum":1,"maximum":50}});
        let mut required = vec!["symbol"];
        match op {
            "code_duplicates" => {
                props =
                    json!({"offset":{"type":"integer","minimum":0},"snapshot":{"type":"string"}});
                required.clear();
            }
            "code_index" => {
                props = json!({"confirm":{"type":"boolean","const":true}});
                required = vec!["confirm"]
            }
            "code_explore" => {
                required.clear();
                props["worktrees"] = json!({"type":"boolean","description":"Show local linked branches and file overlaps without indexing."});
                props["sites_only"] = json!({"type":"boolean","description":"For edits, return compact candidate definition and call lines grouped by file. Verify at source."});
            }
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
    // For an edge: qualified peer and local endpoint. Old snapshots
    // deserialize without these and cannot cross ambiguous boundaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    qualified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lexical: Option<String>,
}
#[derive(Default, Serialize, Deserialize)]
struct Symbol {
    definitions: Vec<Site>,
    callers: Vec<Site>,
    callees: Vec<Site>,
    truncated: bool,
    // Count discarded sites without retaining their payloads.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    overflow: BTreeMap<String, usize>,
}
type Graph = BTreeMap<String, Symbol>;
impl Symbol {
    // The local spool retains all sites for streaming, one source file at a time.
    fn add(&mut self, kind: &str, site: Site) {
        match kind {
            "def" => self.definitions.push(site),
            "in" => self.callers.push(site),
            _ => self.callees.push(site),
        }
    }
    fn add_preview(&mut self, kind: &str, site: Site) {
        let list = match kind {
            "def" => &mut self.definitions,
            "in" => &mut self.callers,
            _ => &mut self.callees,
        };
        if list.len() < 256 {
            list.push(site)
        } else {
            let key = match kind {
                "def" => format!("def:{}", site.symbol),
                "in" => "in".into(),
                _ => "out".into(),
            };
            *self.overflow.entry(key).or_default() += 1;
            self.truncated = true
        }
    }
}
struct Scan<'a> {
    file: &'a str,
    graph: &'a mut Graph,
    scope: Vec<String>,
    parent_import: bool,
    owner: Option<String>,
}
impl Scan<'_> {
    fn site(&self, id: &syn::Ident, symbol: String) -> Site {
        Site {
            file: self.file.into(),
            line: id.span().start().line,
            symbol,
            qualified: None,
            local: None,
            lexical: None,
        }
    }
    fn qualify(&self, id: &syn::Ident) -> String {
        if self.scope.is_empty() {
            id.to_string()
        } else {
            format!("{}::{id}", self.scope.join("::"))
        }
    }
    fn define(&mut self, id: &syn::Ident, kind: &str) {
        let mut site = self.site(id, kind.into());
        site.qualified = Some(self.qualify(id));
        self.graph
            .entry(id.to_string())
            .or_default()
            .add("def", site);
    }
    fn function(&mut self, id: &syn::Ident, body: &syn::Block) {
        self.define(id, "fn");
        let old = self.owner.replace(self.qualify(id));
        self.visit_block(body);
        self.owner = old;
    }
    fn call(&mut self, id: &syn::Ident, target: Option<String>, lexical: Option<String>) {
        if let Some(owner) = &self.owner {
            let mut outgoing = self.site(id, id.to_string());
            outgoing.local = Some(owner.clone());
            outgoing.lexical = lexical.clone();
            outgoing.qualified = target.clone();
            let mut incoming = self.site(id, leaf(owner).to_owned());
            incoming.qualified = Some(owner.clone());
            incoming.local = target;
            incoming.lexical = lexical;
            self.graph
                .entry(leaf(owner).to_owned())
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
    fn visit_item_mod(&mut self, item: &syn::ItemMod) {
        let old = self.parent_import;
        self.parent_import=item.content.as_ref().is_some_and(|(_,items)|items.iter().any(|i|matches!(i,syn::Item::Use(u) if matches!(&u.tree,syn::UseTree::Path(p) if p.ident=="super" && matches!(p.tree.as_ref(),syn::UseTree::Glob(_))))));
        self.scope.push(item.ident.to_string());
        syn::visit::visit_item_mod(self, item);
        self.parent_import = old;
        self.scope.pop();
    }
    fn visit_item_impl(&mut self, item: &syn::ItemImpl) {
        let ty = match item.self_ty.as_ref() {
            syn::Type::Path(path) => path.path.segments.last().map(|s| s.ident.to_string()),
            _ => None,
        };
        if let Some(ty) = ty {
            self.scope.push(ty);
            syn::visit::visit_item_impl(self, item);
            self.scope.pop();
        } else {
            syn::visit::visit_item_impl(self, item);
        }
    }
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
        self.scope.push(i.ident.to_string());
        syn::visit::visit_item_trait(self, i);
        self.scope.pop();
    }
    // Only macros whose arguments are expressions. Never expand project code.
    fn visit_macro(&mut self, mac: &syn::Macro) {
        if !mac.path.is_ident("assert")
            && !mac.path.is_ident("assert_eq")
            && !mac.path.is_ident("assert_ne")
        {
            return;
        }
        if let Ok(args) = mac.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            for expr in &args {
                self.visit_expr(expr);
            }
        }
    }
    fn visit_expr_call(&mut self, e: &syn::ExprCall) {
        if let syn::Expr::Path(p) = e.func.as_ref() {
            if let Some(segment) = p.path.segments.last() {
                let path = &p.path.segments;
                let qualified = (path.len() > 1).then(|| {
                    path.iter()
                        .map(|s| s.ident.to_string())
                        .collect::<Vec<_>>()
                        .join("::")
                });
                let lexical = if self.scope.is_empty()
                    || p.qself.is_some()
                    || p.path.leading_colon.is_some()
                    || path.first().is_some_and(|s| s.ident == "crate")
                {
                    None
                } else {
                    let relative = qualified
                        .clone()
                        .unwrap_or_else(|| segment.ident.to_string());
                    let mut path = format!("{}::{}", self.scope.join("::"), relative);
                    if self.parent_import && qualified.is_none() {
                        let parent = &self.scope[..self.scope.len() - 1];
                        let alternate = if parent.is_empty() {
                            relative
                        } else {
                            format!("{}::{relative}", parent.join("::"))
                        };
                        path.push('|');
                        path.push_str(&alternate);
                    }
                    Some(path)
                };
                self.call(
                    &segment.ident,
                    qualified.map(|q| q.strip_prefix("crate::").unwrap_or(&q).to_owned()),
                    lexical,
                )
            }
        }
        syn::visit::visit_expr_call(self, e)
    }
    fn visit_expr_method_call(&mut self, e: &syn::ExprMethodCall) {
        self.call(&e.method, None, None);
        syn::visit::visit_expr_method_call(self, e)
    }
}
fn module_scope(file: &str) -> Vec<String> {
    let file = file
        .strip_prefix("src/")
        .or_else(|| file.rsplit_once("/src/").map(|(_, rest)| rest))
        .unwrap_or(file);
    let mut parts: Vec<_> = file
        .trim_end_matches(".rs")
        .split('/')
        .map(str::to_owned)
        .collect();
    if parts
        .last()
        .is_some_and(|name| matches!(name.as_str(), "lib" | "main" | "mod"))
    {
        parts.pop();
    }
    parts
}
fn leaf(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn scope_node(mut node: Symbol, name: &str) -> Symbol {
    if name.contains("::") {
        let unique = node.definitions.len() == 1 && !node.truncated;
        node.definitions
            .retain(|d| d.qualified.as_deref() == Some(name));
        node.callees.retain(|e| e.local.as_deref() == Some(name));
        node.callers.retain(|e| {
            e.local.as_deref() == Some(name)
                || (unique && !node.definitions.is_empty() && e.local.is_none())
        });
    }
    node
}

pub(crate) mod catalog;
mod duplicates;
mod insights;
pub(crate) mod languages;
mod overlay;
mod quality;
mod spool;
pub(crate) mod stream;
pub(crate) use spool::included_paths;
pub(crate) mod stats;
#[cfg(test)]
use spool::index;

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
    // A dispatcher can have hundreds of outgoing calls but a specific
    // leaf often has just one caller. Share the lookup budget in both directions.
    let mut reads = 0;
    if let Some(end) = target.filter(|name| name.contains("::") && start.contains("::")) {
        let back = walk(end, Some(start), hops, limit, true, &mut reads, &mut read)?;
        if back["path"].is_array() {
            return Ok(back);
        }
    }
    walk(start, target, hops, limit, false, &mut reads, &mut read)
}

fn walk(
    start: &str,
    target: Option<&str>,
    hops: usize,
    limit: usize,
    reverse: bool,
    reads: &mut usize,
    read: &mut impl FnMut(&str) -> Result<Symbol>,
) -> Result<Value> {
    let mut queue = VecDeque::from([(start.to_owned(), Vec::<Site>::new())]);
    let mut seen = BTreeSet::from([start.to_owned()]);
    let mut paths = vec![];
    let mut partial = false;

    while let Some((name, path)) = queue.pop_front() {
        if *reads >= if reverse { 16 } else { 64 } {
            partial = true;
            break;
        }
        let raw = read(leaf(&name))?;
        partial |= raw.definitions.len() > 1;
        let node = scope_node(raw, &name);
        *reads += 1;
        partial |= node.truncated;
        if node.definitions.len() != 1 {
            partial = true;
            continue;
        }
        let edges = if target.is_some() && !reverse {
            node.callees
        } else {
            node.callers
        };
        for edge in edges {
            let peer = edge.qualified.as_ref().unwrap_or(&edge.symbol).clone();
            if !seen.insert(peer.clone()) {
                continue;
            }
            let mut next = path.clone();
            let hit = target == Some(&edge.symbol) || target == Some(peer.as_str());
            if reverse {
                // Report the original call site in caller -> callee order.
                let mut forward = edge;
                forward.symbol = leaf(&name).to_string();
                forward.local = Some(peer.clone());
                forward.qualified = Some(name.clone());
                next.push(forward);
            } else {
                next.push(edge);
            }
            if hit {
                if reverse {
                    next.reverse();
                }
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
                    queue.push_back((peer, next))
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
    let s = value.as_str().context("expected an exact identifier")?;
    let s = s.strip_prefix("crate::").unwrap_or(s);
    ensure!(
        s.len() <= 256
            && s.split("::")
                .all(|part| syn::parse_str::<syn::Ident>(part).is_ok()
                    || (!part.is_empty()
                        && part
                            .starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$'))
                        && part
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '?' | '!')))),
        "Expected a symbol path"
    );
    Ok(s)
}
fn edit_sites(node: &Symbol, limit: usize, version: &str, skipped: bool) -> Result<Value> {
    let mut files: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for site in node.definitions.iter().chain(&node.callers).take(limit) {
        files.entry(&site.file).or_default().insert(site.line);
    }
    let result = json!({"snapshot":version,"candidate_lines":files,"ambiguous":node.definitions.len()!=1,
        "partial":skipped || node.truncated || node.definitions.len()+node.callers.len()>limit});
    ensure!(
        serde_json::to_vec(&result)?.len() <= 65536,
        "Result exceeds 64KiB. Reduce limit"
    );
    Ok(result)
}

fn publish_index(root: &Path, force: bool) -> Result<Value> {
    let db = CodeIndex::open()?;
    let mut summary = spool::publish(root, &key(root), &db, force)?;
    strip_dashboard(&mut summary);
    Ok(summary)
}

/// The canonical checkout key and published head are the project registration.
pub(crate) fn ingest(root: &Path, dry_run: bool, scoped: bool) -> Result<Option<Value>> {
    ingest_with_mode(root, dry_run, scoped, false)
}

pub(crate) fn reindex(root: &Path) -> Result<Option<Value>> {
    ingest_with_mode(root, false, false, true)
}

fn ingest_with_mode(
    root: &Path,
    dry_run: bool,
    scoped: bool,
    force: bool,
) -> Result<Option<Value>> {
    let root = root.canonicalize().context("invalid project path")?;
    ensure!(root.is_dir(), "Expected a project directory");
    if !spool::detects(&root)? {
        return Ok(None);
    }
    ensure!(!scoped, "Code snapshots use configured Ferrosa, without MCP, tenant or session overrides. Use entities mode for scoped memory ingestion.");
    let mut report = if dry_run {
        spool::preview(&root)?
    } else {
        publish_index(&root, force)?
    };
    strip_dashboard(&mut report);
    report["indexer"] = json!("forge_code_v1");
    report["workspace"] = json!(key(&root));
    report["dry_run"] = json!(dry_run);
    Ok(Some(report))
}

fn execute(op: &str, args: Value) -> Result<Value> {
    let root = std::env::current_dir()?.canonicalize()?;
    if op == "code_explore" && args["worktrees"] == true {
        let mut report = crate::worktrees::report(&root)?;
        let trees = report["worktrees"]
            .as_array_mut()
            .context("invalid inventory")?;
        let total = trees.len();
        trees.truncate(args["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize);
        for row in trees {
            for key in ["edits", "index", "path"] {
                row.as_object_mut().unwrap().remove(key);
            }
            if let Some(overlap) = row["overlap"].as_array_mut() {
                overlap.truncate(3);
            }
        }
        report["total"] = json!(total);
        ensure!(serde_json::to_vec(&report)?.len() < 65536, "Reduce limit");
        return Ok(report);
    }
    if op == "code_index" {
        ensure!(args["confirm"] == true, "Indexing requires confirm=true");
        return publish_index(&root, false);
    }
    let workspace = key(&root);
    let tools = TOOLS[1..]
        .iter()
        .map(|(n, _)| forge_mcp_server::wire_name(n))
        .collect::<Vec<_>>();
    let db = CodeIndex::open()?;
    let Some(version) = db.get(&workspace, "head", "@current")? else {
        return Ok(json!({"indexed":false,"next":"frg_code_index","tools":tools}));
    };
    let mut meta: Value = serde_json::from_str(
        &db.get(&workspace, &version, "@metadata")?
            .context("Snapshot expired")?,
    )?;
    if op == "code_duplicates" {
        ensure!(
            meta["duplicates"].is_object(),
            "Refresh this checkout with frg ingest"
        );
        if let Some(expected) = args["snapshot"].as_str() {
            ensure!(expected == version, "Index changed. Restart paging.");
        }
        if let Some(offset) = args["offset"].as_u64() {
            stream::replace_page(&root, &version, &mut meta["duplicates"], offset.try_into()?)?;
        }
        return Ok(json!({"snapshot":version,"duplicates":meta["duplicates"]}));
    }
    strip_dashboard(&mut meta);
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
    let read =
        |name: &str| -> Result<Symbol> { overlay::read(&db, &workspace, &version, &meta, name) };
    let node = scope_node(read(leaf(symbol))?, symbol);
    if op == "code_explore" && args["sites_only"] == true {
        return edit_sites(&node, limit, &version, meta["skipped_files"] != 0);
    }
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

fn strip_dashboard(meta: &mut Value) {
    if let Some(map) = meta.as_object_mut() {
        map.remove("graph");
        map.remove("insights");
        map.remove("duplicates");
        map.remove("quality");
    }
}

pub(crate) fn key(root: &Path) -> String {
    digest(root.as_os_str().as_encoded_bytes())
}
pub(crate) fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            write!(s, "{b:02x}").unwrap();
            s
        })
}
pub(crate) fn cache() -> Result<std::path::PathBuf> {
    Ok(dirs::cache_dir()
        .context("No local cache directory")?
        .join("forge/code"))
}
pub(crate) fn refresh(root: &Path, db: &CodeIndex) -> Result<Value> {
    spool::publish(root, &key(root), db, false)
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
        let impact = trace("entry", None, 6, 10, read).unwrap();
        let impacted = impact["paths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| {
                path.as_array().unwrap().last().unwrap()["qualified"]
                    .as_str()
                    .unwrap()
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(impacted, BTreeSet::from(["run", "one::work", "two::work"]));
    }
    #[test]
    fn traversal_does_not_join_unrelated_definitions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            r#"
            fn start(){a::work();}
            fn unclear(x: T){x.work();}
            mod a { pub fn work(){left();} }
            mod b { pub fn work(){right();} }
            fn right(){} fn left(){}
        "#,
        )
        .unwrap();
        let (graph, _) = index(dir.path()).unwrap();
        let read = |name: &str| Ok(serde_json::from_value(serde_json::to_value(&graph[name])?)?);
        let bad = trace("start", Some("right"), 3, 10, read).unwrap();
        assert!(bad["path"].is_null(), "{bad}");
        assert_eq!(
            trace("start", Some("left"), 2, 10, read).unwrap()["path"][1]["symbol"],
            "left"
        );
        let ambiguous = trace("unclear", Some("right"), 3, 10, read).unwrap();
        assert!(ambiguous["path"].is_null());
        assert_eq!(ambiguous["partial"], true);
        let impact = trace("right", None, 3, 10, read).unwrap();
        assert!(!impact.to_string().contains("start"));
    }
    #[test]
    fn resolves_lexical_calls_across_module_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/router")).unwrap();
        std::fs::write(
            root.join("src/router.rs"),
            "fn entry(){prepare(); child::parse();} fn prepare(){ready();}",
        )
        .unwrap();
        std::fs::write(root.join("src/router/child.rs"), "fn parse(){decode();}").unwrap();
        std::fs::write(
            root.join("src/other.rs"),
            "fn prepare(){wrong();} fn parse(){wrong();}",
        )
        .unwrap();
        let (graph, _) = index(root).unwrap();
        let read = |name: &str| Ok(serde_json::from_value(serde_json::to_value(&graph[name])?)?);
        for target in ["ready", "decode"] {
            assert!(trace("router::entry", Some(target), 2, 10, read).unwrap()["path"].is_array());
        }
        assert!(trace("router::entry", Some("wrong"), 2, 10, read).unwrap()["path"].is_null());
        assert_eq!(
            scope_node(read("parse").unwrap(), "router::child::parse")
                .callers
                .len(),
            1
        );
    }
    #[test]
    fn traces_past_wide_dispatcher_without_increasing_frontier() {
        let dir = tempfile::tempdir().unwrap();
        let mut src = String::from("mod api {fn dispatch(){");
        for n in 0..80 {
            src.push_str(&format!("noise{n}();"));
        }
        src.push_str("start();} fn start(){middle();} fn middle(){end();} fn end(){}}");
        std::fs::write(dir.path().join("lib.rs"), src).unwrap();
        let (graph, _) = index(dir.path()).unwrap();
        let read = |name: &str| Ok(serde_json::from_value(serde_json::to_value(&graph[name])?)?);
        let path = trace("api::dispatch", Some("api::end"), 3, 10, read).unwrap();
        assert_eq!(path["path"][0]["qualified"], "api::start");
        assert_eq!(path["path"][2]["qualified"], "api::end");
        assert!(trace("api::dispatch", Some("api::end"), 2, 10, read).unwrap()["path"].is_null());
    }
    #[test]
    fn assert_arguments_follow_explicit_parent_imports() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("reader.rs"),"mod tests {use super::*;fn test(){assert!(read());assert_eq!(read(), true);}} fn read()->bool{true}").unwrap();
        let (mut graph, _) = index(dir.path()).unwrap();
        assert_eq!(
            scope_node(graph.remove("read").unwrap(), "reader::read")
                .callers
                .len(),
            2
        );
    }
    #[test]
    fn compact_sites_flag_hidden_results() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            "fn one(){two();}
fn two(){}",
        )
        .unwrap();
        let (graph, _) = index(dir.path()).unwrap();
        let node = &graph["two"];
        assert_eq!(edit_sites(node, 1, "v", false).unwrap()["partial"], true);
        let result = edit_sites(node, 2, "v", false).unwrap();
        assert_eq!(result["candidate_lines"]["lib.rs"], json!([1, 2]));
        assert_eq!(result["partial"], false);
    }
    #[test]
    fn typed_paths_and_scoped_calls() {
        assert_eq!(module_scope("src/parser/mod.rs"), ["parser"]);
        assert_eq!(module_scope("some/src/parser.rs"), ["parser"]);
        assert_eq!(module_scope("othersrc/lib.rs"), ["othersrc"]);
        assert_eq!(
            identifier(&json!("crate::parser::parse")).unwrap(),
            "parser::parse"
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lib.rs"),"struct A; struct B; impl A {fn go(){one();}} impl B{fn go(){two();}} fn start(){crate::A::go();}").unwrap();
        let (graph, _) = index(dir.path()).unwrap();
        let read = |name: &str| Ok(serde_json::from_value(serde_json::to_value(&graph[name])?)?);
        assert_eq!(
            trace("start", Some("one"), 2, 10, read).unwrap()["path"][1]["symbol"],
            "one"
        );
        assert!(trace("start", Some("two"), 2, 10, read).unwrap()["path"].is_null());
        assert_eq!(scope_node(read("go").unwrap(), "A::go").callers.len(), 1);
        assert!(scope_node(read("go").unwrap(), "B::go").callers.is_empty());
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
