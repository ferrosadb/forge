#!/usr/bin/env python3
"""Write the tables of the reference page from the frg on the search path.

  generate.py FOLDER

Writes commands.adoc and tools.adoc into FOLDER. The groups below are the only
hand-written part. A command that is in no group, or a group that names a
command frg does not have, stops the program, so the page cannot fall behind.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

COMMAND_GROUPS = {
    "Run commands and shorten output": [
        "run", "test-summary", "log-distill", "lint-dedup", "diff-filter", "log-monitor",
    ],
    "Search and read code": [
        "grep", "glob", "outline", "digest", "excerpt", "lookup", "project-detect", "project_summary", "dep-tree",
    ],
    "Check code": [
        "smell-detect", "cognitive-complexity", "coverage-gate", "doc-coverage", "todo-extract", "secret-scan",
        "deps-audit", "threat-scan", "fail-loud-scan", "concurrency-scan", "materialization-scan", "format-fix",
        "mermaid-validate",
    ],
    "Compare versions and branches": ["schema-diff", "api-diff", "merge-check", "dsm"],
    "Track work": ["checklist", "task", "sheet"],
    "Index code": ["ingest", "code-stats", "worktrees"],
    "Read web pages and add documents to memory": [
        "fetch-url", "web-search", "ingest-url", "ingest-paper", "ingest-corpus", "ingest-descriptions",
        "fmem-skill-ingest", "context-check",
    ],
    "Connect agents": ["init", "plugin", "hook", "context", "tool-aliases", "mcp-probe"],
    "See what Forge saved you": ["gain", "analytics", "clear-analytics", "discover"],
}
WITH_SUBCOMMANDS = ["checklist", "task", "sheet", "dsm"]
PROJECTS = {
    "Rust": ("Cargo.toml", '[package]\nname = "sample"\nversion = "0.1.0"\n'),
    "Go": ("go.mod", "module sample\n"),
    "Node.js": ("package.json", "{}\n"),
    "Python": ("pyproject.toml", "[project]\n"),
    "Elixir": ("mix.exs", ""),
}


def output_of(*arguments: str) -> str:
    done = subprocess.run(["frg", *arguments], capture_output=True, text=True, check=True, timeout=60)
    return done.stdout


def commands_in(help_text: str) -> dict:
    """Read the Commands: section of a help text: name to description."""
    found, inside = {}, False
    for line in help_text.splitlines():
        if line == "Commands:":
            inside = True
        elif inside and not line.strip():
            break
        elif inside:
            match = re.match(r"^  ([a-z][\w-]*)\s+(\S.*)$", line)
            if match is None:
                raise SystemExit(f"cannot read this line of the frg help: {line!r}")
            found[match.group(1)] = match.group(2)
    found.pop("help", None)
    if not found:
        raise SystemExit("the frg help lists no commands")
    return found


def cell(text: str) -> str:
    """Text for a table cell: one line, with AsciiDoc characters made plain."""
    text = re.sub(r"\s*\[aliases: ([\w-]+)\]", r". Short name: `\1`", " ".join(text.split()))
    return text.replace("{", "\\{").replace("|", "{vbar}")


def table(widths: str, head: tuple, rows: list) -> list:
    lines = [f'[cols="{widths}",options="header"]', "|===", "| " + " | ".join(head), ""]
    for row in rows:
        lines += [*(f"| {value}" for value in row), ""]
    return [*lines[:-1], "|===", ""]


def command_page() -> str:
    commands = commands_in(output_of("--help"))
    grouped = [name for names in COMMAND_GROUPS.values() for name in names]
    if sorted(grouped) != sorted(commands):
        missing, unknown = set(commands) - set(grouped), set(grouped) - set(commands)
        raise SystemExit(f"generate.py: commands in no group: {sorted(missing)}; not in frg: {sorted(unknown)}")
    lines = []
    for title, names in COMMAND_GROUPS.items():
        rows = [(f"`frg {name}`", cell(commands[name])) for name in names]
        lines += [f"=== {title}", "", *table("2,5", ("Command", "What it does"), rows)]
        for name in (n for n in names if n in WITH_SUBCOMMANDS):
            parts = commands_in(output_of(name, "--help"))
            rows = [(f"`frg {name} {part}`", cell(text)) for part, text in parts.items()]
            lines += [f".Parts of `frg {name}`", *table("2,5", ("Command", "What it does"), rows)]
    return "\n".join(lines)


def tools_of(folder: Path, everything: bool = False) -> dict:
    """Start the MCP server in a folder and return its tools by name."""
    messages = [
        {"id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "reference-page", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/list", "params": {"include_all": True} if everything else {}},
    ]
    text = "".join(json.dumps({"jsonrpc": "2.0", **message}) + "\n" for message in messages)
    done = subprocess.run(
        ["frg", "--mcp"], input=text, capture_output=True, text=True, check=True, timeout=60, cwd=folder
    )
    for line in done.stdout.splitlines():
        answer = json.loads(line)
        if answer.get("id") == 2:
            return {tool["name"]: tool for tool in answer["result"]["tools"]}
    raise SystemExit(f"frg --mcp did not list its tools: {done.stdout}{done.stderr}")


def first_sentence(tool: dict) -> str:
    text = " ".join(tool["description"].split())
    return cell(re.split(r"(?<=[A-Za-z0-9)`'])\.\s+(?=[A-Z])", text)[0].rstrip("."))


def subcommands(tool: dict) -> str:
    values = tool["inputSchema"]["properties"].get("command", {}).get("enum", [])
    return ", ".join(f"`{value}`" for value in values) or "none"


def tool_page() -> str:
    with tempfile.TemporaryDirectory() as temporary:
        empty = Path(temporary) / "empty"
        empty.mkdir()
        always, everything = tools_of(empty), tools_of(empty, everything=True)
        language_rows = []
        for language, (name, content) in PROJECTS.items():
            folder = Path(temporary) / name.replace(".", "-")
            folder.mkdir()
            (folder / name).write_text(content, encoding="utf-8")
            found = tools_of(folder)
            extra = [tool for key, tool in found.items() if key not in always]
            if not extra:
                raise SystemExit(f"generate.py: frg offers no tool for a {language} project")
            language_rows += [(language, f"`{tool['name']}`", subcommands(tool)) for tool in extra]
    lines = ["=== In every project", ""]
    rows = [(f"`{name}`", first_sentence(tool)) for name, tool in always.items()]
    lines += table("1,3", ("Tool", "What it does"), rows)
    lines += ["=== For the language of the project", ""]
    lines += table("1,2,3", ("Project", "Tool", "Values of its `command` argument"), language_rows)
    lines += ["=== On request", ""]
    rows = [(f"`{name}`", first_sentence(tool)) for name, tool in everything.items() if name not in always]
    lines += table("1,3", ("Tool", "What it does"), rows)
    return "\n".join(lines)


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: generate.py FOLDER")
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "commands.adoc").write_text(command_page().rstrip("\n") + "\n", encoding="utf-8")
    (folder / "tools.adoc").write_text(tool_page().rstrip("\n") + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
