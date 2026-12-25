//! Parse one file at a time. Use syntax nodes for decisions and calls, never comments or strings.
use super::*;
use tree_sitter::{Language, Node, Parser};
fn grammar(ext: &str) -> Option<(&'static str, Language)> {
    let (name, lang) = match ext {
        "rs" => ("Rust", tree_sitter_rust::LANGUAGE),
        "py" | "pyi" => ("Python", tree_sitter_python::LANGUAGE),
        "cpp" | "hpp" | "cxx" | "hxx" | "cc" | "hh" | "h" | "ipp" => {
            ("C++", tree_sitter_cpp::LANGUAGE)
        }
        "c" => ("C", tree_sitter_c::LANGUAGE),
        "cs" => ("C#", tree_sitter_c_sharp::LANGUAGE),
        "go" => ("Go", tree_sitter_go::LANGUAGE),
        "swift" => ("Swift", tree_sitter_swift::LANGUAGE),
        "ex" | "exs" => ("Elixir", tree_sitter_elixir::LANGUAGE),
        "java" => ("Java", tree_sitter_java::LANGUAGE),
        "ts" | "cts" | "mts" => ("TypeScript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
        "tsx" => ("TSX", tree_sitter_typescript::LANGUAGE_TSX),
        "js" | "jsx" | "cjs" | "mjs" => ("JavaScript", tree_sitter_javascript::LANGUAGE),
        "sv" | "v" | "vh" | "svh" => ("Verilog / SystemVerilog", tree_sitter_verilog::LANGUAGE),
        "scala" | "sc" => ("Scala / Chisel", tree_sitter_scala::LANGUAGE),
        _ => return None,
    };
    Some((name, lang.into()))
}
pub(crate) fn supports(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .and_then(grammar)
        .is_some()
}
#[derive(Default)]
pub(super) struct Analysis {
    pub lang: &'static str,
    pub graph: Graph,
    pub sketches: Vec<duplicates::Sketch>,
    pub cyclomatic: usize,
    pub cognitive: usize,
    pub partial: bool,
}
fn field<'a>(n: Node<'a>, fields: &[&str]) -> Option<Node<'a>> {
    fields.iter().find_map(|key| n.child_by_field_name(key))
}
fn ident<'a>(mut n: Node<'a>, src: &'a str) -> Option<&'a str> {
    for _ in 0..16 {
        if n.child_count() == 0 {
            let id = src.get(n.byte_range())?;
            return (id.len() <= 192
                && id
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$'))
            .then_some(id);
        }
        if n.kind() == "module_header" {
            n = n.named_child(1)?;
            continue;
        }
        n = field(
            n,
            &[
                "name",
                "field",
                "attribute",
                "declarator",
                "function",
                "target",
                "member",
                "right",
            ],
        )
        .or_else(|| n.named_child(0))?;
    }
    None
}
fn declaration<'a>(node: Node<'a>, src: &'a str) -> Option<(&'a str, &'static str)> {
    let kind = match node.kind() {
        "function_item"
        | "function_definition"
        | "function_declaration"
        | "method_declaration"
        | "constructor_declaration"
        | "method_definition"
        | "local_function_statement"
        | "function_body_declaration" => "fn",
        "variable_declarator"
            if field(node, &["value"])
                .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression")) =>
        {
            "fn"
        }
        "class_definition"
        | "class_declaration"
        | "struct_specifier"
        | "class_specifier"
        | "type_spec"
        | "interface_declaration"
        | "module_declaration"
        | "object_definition"
        | "trait_definition"
        | "struct_declaration"
        | "type_alias_declaration" => "type",
        "call"
            if field(node, &["target"])
                .and_then(|t| ident(t, src))
                .is_some_and(|s| matches!(s, "def" | "defp" | "defmodule" | "defmacro")) =>
        {
            let args = node.named_child(1)?;
            return Some((
                ident(args, src)?,
                if src[node.byte_range()].starts_with("defmodule") {
                    "type"
                } else {
                    "fn"
                },
            ));
        }
        _ => return None,
    };
    let name = field(node, &["name", "declarator"]).or_else(|| node.named_child(0))?;
    Some((ident(name, src)?, kind))
}
fn call<'a>(node: Node<'a>, src: &'a str) -> Option<&'a str> {
    match node.kind() {
        "call"
        | "call_expression"
        | "invocation_expression"
        | "method_invocation"
        | "function_subroutine_call"
        | "module_instantiation"
        | "checker_instantiation"
        | "subroutine_call" => {
            let target =
                field(node, &["function", "name", "target"]).or_else(|| node.named_child(0))?;
            ident(target, src)
        }
        _ => None,
    }
}
fn decision(n: Node<'_>, src: &str) -> bool {
    match n.kind() {
        "if_statement"
        | "if_expression"
        | "if"
        | "elif_clause"
        | "for_statement"
        | "for_expression"
        | "for_in_statement"
        | "while_statement"
        | "while_expression"
        | "do_statement"
        | "catch_clause"
        | "except_clause"
        | "match_arm"
        | "switch_case"
        | "switch_section"
        | "case_clause"
        | "expression_case"
        | "case_item"
        | "conditional_statement"
        | "loop_statement"
        | "conditional_expression"
        | "ternary_expression"
        | "guard_statement" => true,
        "call" => field(n, &["target"])
            .and_then(|t| ident(t, src))
            .is_some_and(|s| matches!(s, "if" | "unless" | "case" | "cond" | "for")),
        _ => false,
    }
}
pub(super) fn analyze(file: &str, src: &str) -> Result<Analysis> {
    let (lang, grammar) = grammar(
        Path::new(file)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or(""),
    )
    .context("Unknown language")?;
    let mut parser = Parser::new();
    parser.set_language(&grammar)?;
    let tree = parser
        .parse(src, None)
        .context("Syntax analysis unavailable")?;
    let mut out = Analysis {
        lang,
        partial: tree.root_node().has_error(),
        ..Default::default()
    };

    let mut cursor = tree.walk();
    let mut owners: Vec<(u32, String)> = Vec::new();
    let mut nesting = Vec::new();
    loop {
        let depth = cursor.depth();
        let n = cursor.node();
        while owners.last().is_some_and(|(d, _)| *d >= depth) {
            owners.pop();
        }
        while nesting.last().is_some_and(|d| *d >= depth) {
            nesting.pop();
        }
        let branch = decision(n, src);
        if branch || matches!(n.kind(), "&&" | "||" | "and" | "or") {
            out.cyclomatic += 1;
            out.cognitive += 1 + if branch { nesting.len() } else { 0 };
            if branch {
                nesting.push(depth);
            }
        }
        let line = n.start_position().row + 1;
        if let Some((id, kind)) = declaration(n, src) {
            if kind == "fn" {
                out.cyclomatic += 1;
                if let Some(sketch) = duplicates::sketch(n, src, id) {
                    out.sketches.push(sketch);
                }
            }
            if lang != "Rust" {
                let q = owners
                    .last()
                    .map_or_else(|| id.to_owned(), |(_, o)| format!("{o}::{id}"));
                if q.len() <= 256 {
                    out.graph.entry(id.into()).or_default().add(
                        "def",
                        Site {
                            symbol: kind.into(),
                            file: file.into(),
                            line,
                            qualified: Some(q.clone()),
                            local: None,
                            lexical: None,
                        },
                    );
                    owners.push((depth, q));
                }
            }
        } else if lang != "Rust" {
            if let (Some((_, owner)), Some(target)) = (owners.last(), call(n, src)) {
                if !(lang == "Elixir"
                    && n.parent().is_some_and(|p| p.kind() == "arguments")
                    && target == leaf(owner))
                {
                    let mut site = Site {
                        symbol: target.into(),
                        file: file.into(),
                        line,
                        qualified: None,
                        local: Some(owner.clone()),
                        lexical: None,
                    };
                    out.graph
                        .entry(leaf(owner).into())
                        .or_default()
                        .add("out", site.clone());
                    site.symbol = leaf(owner).into();
                    site.qualified = site.local.take();
                    out.graph.entry(target.into()).or_default().add("in", site);
                }
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Ok(out);
            }
        }
    }
}
#[test]
fn languages() {
    for (ext, body) in [
        ("swift", "func demo() { work() }"),
        ("ts", "function demo() { work() }"),
        ("tsx", "const demo = () => work()"),
        ("js", "function demo() { work() }"),
        ("go", "package a\nfunc demo() { work() }\n"),
        ("py", "def demo():\n    work()"),
        ("java", "class Foo { void demo() { work(); } }"),
        ("cs", "class Foo { void demo() { work(); } }"),
        ("cpp", "void demo() { work(); }"),
        ("c", "void demo() { work(); }"),
        ("scala", "class Foo { def demo() = work() }"),
        ("ex", "defmodule Foo do\n def demo() do\n work()\n end\nend"),
        ("sv", "module demo; work u0(); endmodule"),
    ] {
        let a = analyze(&format!("a.{ext}"), body).unwrap();
        assert!(
            a.graph.get("demo").is_some_and(
                |s| !s.definitions.is_empty() && s.callees.iter().any(|c| c.symbol == "work")
            ),
            "{ext}: {}",
            serde_json::to_string(&a.graph).unwrap()
        );
    }
}
