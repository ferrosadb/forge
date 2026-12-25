# forge (frg)

Token-saving tools for coding agents. A single binary (`frg`) with structured-JSON subcommands and an MCP server, so agents can consume compact, machine-readable output instead of raw terminal noise. Forge also includes a Claude Code hook integration and a Goose workflow skill.

[![CI](https://github.com/ferrosadb/forge/actions/workflows/ci.yml/badge.svg)](https://github.com/ferrosadb/forge/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**Status:** developer preview. Forge is useful today, but the public API and MCP tool surface may still change before a 1.0 release.

## Community and support

Join the [Ferrosa Discord](https://discord.gg/BTpKMp9HRM) to discuss workflows,
ask questions, and report issues with the community and maintainers.

## Why forge?

Raw `cargo`, `go test`, `pytest`, and `git diff` output is verbose and token-expensive. `frg` wraps the most common operations and returns structured JSON: errors with file paths and line numbers, warnings grouped by rule, summaries instead of wall-of-text logs. The MCP layer surfaces the same tools directly to Claude Code without shell round-trips.

---

## Installation

Pick one of three routes.

### Homebrew (macOS Apple silicon, Linux x86_64)

```sh
brew install ferrosadb/tap/forge
frg --version
```

### Release download

Download the archive for your platform from the
[latest release](https://github.com/ferrosadb/forge/releases/latest), check it
against the release's `SHA256SUMS` file, unpack it, and put `frg` on your `PATH`.

| Platform | Archive |
|----------|---------|
| macOS Apple silicon | `frg-macos-aarch64.tar.gz` |
| Linux x86_64 | `frg-linux-x86_64.tar.gz` |
| Linux aarch64 | `frg-linux-aarch64.tar.gz` |
| Windows x86_64 | `frg-windows-x86_64.zip` |

```sh
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf frg-macos-aarch64.tar.gz
```

### From source

Building from source needs Rust, from [rustup.rs](https://rustup.rs). On macOS it
also needs Apple's command line developer tools; the first `git` command offers
to install them.

```sh
git clone https://github.com/ferrosadb/forge.git
cd forge
cargo install --path crates/cli --locked
```

### Connect your agent

Register the MCP server with `claude mcp add`:

```sh
claude mcp add forge -s user -- /path/to/frg --mcp
```

That writes `mcpServers.forge` into `~/.claude.json`, which is where Claude Code
actually reads it. A `mcpServers` block in `~/.claude/settings.json` is **not
read** — it looks right and does nothing, which is how a correctly installed
server comes to look uninstalled.

Or add it by hand to the same file:

```json
{
  "mcpServers": {
    "forge": {
      "type": "stdio",
      "command": "/path/to/frg",
      "args": ["--mcp"]
    }
  }
}
```

**One server entry, not two.** If `forge` is registered in more than one scope —
`~/.claude.json` (user) and a project `.mcp.json` — with different commands, the
client resolves to whichever scope it reaches first and the other entry is dead.
`claude mcp list` warns when this happens and names both endpoints. Register the
new binary, then remove the stale one:

```sh
claude mcp list                                    # does it report a conflict?
claude mcp remove forge -s user                     # if the user entry is the stale one
claude mcp add forge -s user -- /path/to/frg --mcp  # then add the current path
```

Optionally set `"alwaysLoad": true` on the entry to load forge's tools eagerly
instead of deferring them behind tool search. It costs roughly 18k tokens of
schema on every request, so it is worth it only where the agent is not finding
the tools on its own.

Install the Claude Code hooks, which suggest `frg digest` or `frg excerpt` before
Claude reads a very large file:

```sh
frg init --global
```

Use `frg init --global --show` to inspect the installed hooks and
`frg init --global --uninstall` to remove them. Both merge by exact identity:
they add or remove only the two `Read` entries Forge writes and leave every
other hook in `settings.json` as it was. Before writing, they copy the file to
`~/.ferrosa/backups/harness/<timestamp>/`, and they refuse to touch a file
that is not valid JSON. The Goose integration is a
repository-local skill at [`integrations/goose/forge`](integrations/goose/forge).
Configure that directory through the Goose host's normal extension or
skill-discovery settings.

### As a plugin (Claude Code and Codex)

The `forge` plugin carries the `frg --mcp` server and, for Claude Code, the
same two `Read` hooks `frg init --global` installs. The server starts through
`scripts/frg-mcp`, which runs the installed `frg` and exits 127 with
instructions when there is none. Codex gets the MCP server and no hooks. The
source is [`plugin/forge`](plugin/forge), and `frg` embeds it.

```sh
frg plugin install --harness claude-code [--json]
frg plugin install --harness codex [--json]
```

The plugin lives in the shared local marketplace `ferrosa`, which also lists
fmem's `ferrosa-memory`. Its root defaults to `~/.ferrosa/plugins/current/`,
which the Ferrosa installer creates; pass `--plugin-root DIR` for another one.
`frg plugin install`:

1. Writes `forge/` under the root and adds forge's entry to the root's two
   marketplace manifests by exact identity. It adds the entry when absent,
   leaves it alone when identical, and refuses an entry named `forge` that
   differs. Every other entry stays.
2. Registers the marketplace and installs (or updates) `forge@ferrosa` with
   the harness's own CLI. A `ferrosa` marketplace registered at another path
   is reported, not re-pointed.
3. Checks the plugin is enabled at this frg's version and its MCP server
   answers `initialize`. Running it again changes nothing.
4. Only then removes legacy forge entries (`--no-migrate` keeps them). An
   entry goes only when it is exactly one of the shapes below, and only after
   its whole file is backed up to `~/.ferrosa/backups/harness/<timestamp>/`
   with a `report.json`. Anything else that looks like forge's is left alone
   and reported with the manual change.

| Signature | Entry | Written by |
|---|---|---|
| `frg-init-hook-PreToolUse-Read`, `frg-init-hook-PostToolUse-Read`, `frg-init-hook-PostToolUse-Bash` | `~/.claude/settings.json` hook entries running `frg hook 2>/dev/null \|\| true` | `frg init --global` |
| `claude-json-mcp-coordinator-forge` | `~/.claude.json` `mcpServers.forge` = `{"type":"stdio","command":"~/.ferrosa/bin/frg","args":["--mcp"]}` | ferrosa-coordinator |
| `codex-toml-mcp-coordinator-forge` | `~/.codex/config.toml` `[mcp_servers.forge]` with `command = "~/.ferrosa/bin/frg"`, `args = ["--mcp"]` | ferrosa-coordinator |

`frg plugin migrate --harness H [--dry-run] [--json]` runs step 4 alone, after
verifying the plugin. `frg plugin migrate --undo <timestamp> [--json]`
restores each file the migration wrote, provided it has not changed since. An
edited `settings.json` gets the removed entries re-added instead. Any other
file that changed stops the undo before anything is written. `--json` prints
the report shapes `fmem harness plugin install --json` and `fmem harness
migrate --json` use, with `"tool": "frg"`.

### Codex configuration

Codex reads MCP servers from `~/.codex/config.toml`:

```toml
[mcp_servers.forge]
command = "/path/to/frg"
args = ["--mcp"]
```

Per-tool approval is set under `[mcp_servers.forge.tools.<tool>]`, and `<tool>`
must be the name the server **advertises** — which is the `frg_`-prefixed one:

```toml
[mcp_servers.forge.tools.frg_gitlog]
approval_mode = "approve"

[mcp_servers.forge.tools.frg_outline]
approval_mode = "approve"
```

A key naming a tool the server does not advertise is silently inert: the
setting loads, nothing errors, and the tool falls back to the default approval
behaviour. `frg_list` prints the current inventory, so check an approval key
against it after an upgrade — the names changed once already, when tools moved
under the `frg_` namespace, and a config written before that keeps the old
keys. Each tool's advertised name is the `name` field in that list.

### Uninstall

1. Remove the hooks with `frg init --global --uninstall`, and with
   `frg init --uninstall` in any project where you ran `frg init`.
2. Delete the `forge` entry from the `mcpServers` block you added. Removing the
   hooks leaves it in place. For Claude Code that block is in `~/.claude.json`,
   not `~/.claude/settings.json`.
3. Remove the binary with `brew uninstall ferrosadb/tap/forge` or
   `cargo uninstall forge`, or delete the `frg` you downloaded.
4. Optionally delete Forge's local data: `~/Library/Application Support/forge`
   on macOS, which holds run history and saved raw output, and any `.forge/`
   folders in your projects, which hold checklists, sheet mappings and project
   settings.

---

## CLI reference

Commands that produce structured reports write JSON to stdout unless noted;
commands with an explicit text format, such as `glob --format brief`, are the
exception.

### Log and text processing

| Command | Description |
|---------|-------------|
| `frg test-summary` | Parse stdin test runner output (cargo test, pytest, jest, go test, mix test) into structured pass/fail/skip counts and error locations |
| `frg log-distill [--context N]` | Extract errors and warnings from verbose build logs with surrounding context lines |
| `frg diff-filter` | Filter git diffs: collapse large hunks, skip noise files (lockfiles, generated), summarize binary changes |
| `frg lint-dedup` | Deduplicate lint warnings by rule ID; group by file for compact review |
| `frg log-monitor [--stall-threshold N] [--repeat-threshold N] [--max-events N]` | Detect log stalls, OOM signals, disk pressure, and repeated error patterns in a log stream |
| `frg mermaid-validate` | Validate Mermaid diagram syntax from stdin |

### Code quality and analysis

| Command | Description |
|---------|-------------|
| `frg coverage-gate --coverage <lcov.info> --source <dir> [--baseline N]` | Validate test coverage meets a baseline; enforces complexity-coverage coupling (high-CC code requires higher coverage) |
| `frg smell-detect [paths...]` | Find code smells: long functions, high cyclomatic complexity, deep nesting. `--max-cognitive N` controls the Rust-only cognitive-complexity finding |
| `frg cognitive-complexity [paths...]` | Rank Rust functions by cognitive complexity (SonarSource) to find refactoring targets; `--max-cognitive N` sets the floor, `--top N` caps the list (default 100, `0` = no limit), `--exclude-tests` skips test functions. `--churn` adds a file-level ranking weighted by git churn (`--churn-since` sets the window), scoring files that are both complex and frequently changed highest |
| `frg doc-coverage [paths...]` | Check public API documentation coverage; report undocumented exports |
| `frg threat-scan [paths...]` | Scan for STRIDE attack patterns (spoofing, tampering, repudiation, info disclosure, DoS, elevation) |
| `frg fail-loud-scan [paths...]` | Find swallowed errors, fake success returns, silent fallbacks, and mock-data leaks |
| `frg concurrency-scan [paths...] [--categories ...]` | Detect locks, mutexes, channels, consensus patterns, replication concerns |
| `frg materialization-scan <paths...> [--include-tests] [--max-findings N]` | Find likely unbounded materialization in disk/storage/query I/O paths (Rust + Go): whole-file reads (`read_to_string`/`io.ReadAll`/`os.ReadFile`), query result materialization (`rows_or_empty`/`ALLOW FILTERING` / `for rows.Next()` / `cursor.All`), `collect()` / `slices.Collect`, growing `Vec`/slice via `append`, and map-of-`Vec` / `map[K][]V` grouping |
| `frg todo-extract [paths...]` | Extract TODO/FIXME/HACK comments with git blame attribution and age |
| `frg secret-scan [path]` | Find leaked API keys, credentials, private keys, and tokens |
| `frg deps-audit [path] [--min-severity LEVEL]` | Audit dependency lockfiles (Cargo.lock, package-lock.json, etc.) against a built-in, offline list of known-bad versions (supply-chain attacks, critical CVEs, yanked packages) |

### Architecture and dependencies

| Command | Description |
|---------|-------------|
| `frg dsm extract\|analyze [dir]` | Design Structure Matrix: `extract` returns raw dependency edges; `analyze` runs the full pipeline with cycle detection, cluster identification, metrics, and refactoring suggestions. `--with-cognitive` additionally ranks cognitive complexity hot spots and folds them into the suggestions |
| `frg dsm dead-code [dir]` | Find unreachable declarations via BFS from entry points; `--min-confidence definite\|possible\|all`, `--include-tests`, `--exclude <glob>` (repeatable), skips generated files and `#[cfg(test)]` items |
| `frg dep-tree [dir]` | Build per-module dependency map showing import fan-in and fan-out |
| `frg api-diff` | Diff the public API surface between two files or folders; detect breaking changes |
| `frg schema-diff` | Diff SQL/CQL/Cypher schemas between two files for breaking migration detection |
| `frg merge-check` | Test branch merge-ability without side effects |

### Code discovery and structure

| Command | Description |
|---------|-------------|
| `frg digest [paths...]` | Token-efficient structural summary: functions, types, imports — no bodies. Best first call on an unfamiliar file |
| `frg excerpt <target> [--context N]` | Extract a single named symbol with surrounding context lines |
| `frg lookup <symbol> [--dir DIR]` | Find symbol definitions across the project |
| `frg outline <file>` | Extract function signatures, type definitions, and module structure from a single file |
| `frg glob <pattern> [--format brief\|json\|csv\|table]` | Find files matching a glob pattern; returns bounded per-file path, size, line count, modification time, and generated-file metadata |
| `frg project-detect [dir]` | Auto-detect project type, languages, frameworks, and applicable forge tools |
| `frg format-fix [dir] [--check]` | Auto-detect language and run the appropriate formatter; `--check` for CI |

### Ingestion and knowledge graph

These commands ingest structured knowledge into ferrosa-memory via the `agent_memory` keyspace.

| Command | Description |
|---------|-------------|
| `frg ingest [dir]` | Index source workspaces in Ferrosa, or ingest documents and other supported languages into memory |
| `frg ingest-descriptions [dir]` | LLM-backed one-line descriptions for public entities; supports a configured provider and validates ≤60 words while rejecting prompt-leak strings |
| `frg ingest-url <url>` | Fetch a web page and ingest its structure and concepts as entities |
| `frg fetch-url <url>` | Fetch a web page through Forge's trusted HTTP path and return compact read-only text, sections, and links without persistence |
| `frg web-search <query>` | Search for candidate URLs through an explicitly configured trusted SearXNG backend (`FORGE_WEB_SEARCH_URL` or `SEARXNG_URL`) |
| `frg ingest-paper <source>` | Ingest an academic paper (see [PDF ingestion](#pdf-ingestion)) |
| `frg ingest-corpus <path>` | Ingest corpus markdown distillation files; creates L1/L2/L3 entities with deterministic UUID5 IDs |

`ingest-url` and `fetch-url` share Forge's SSRF guard, sensitive-query stripping,
5 MB response cap, prompt-injection sanitization, and relative-link resolution.
Use `ingest-url` when the page should become durable ferrosa-memory knowledge;
use `fetch-url` when an agent only needs to read the page in the current turn.
Forge ships with no default search provider: `web-search` fails loud until a
user-owned/trusted SearXNG endpoint is configured. SearXNG result titles,
snippets, engines, and URLs are treated as hostile web content: Forge strips
active/hidden markup, removes control characters, decodes entities, blocks
prompt-injection patterns, strips sensitive URL query parameters, caps returned
text, and returns only a deterministic extractive `summary` generated from the
scrubbed text. No LLM summarizer is invoked in the search path.

### Task and workflow management

| Command | Description |
|---------|-------------|
| `frg task create --title TITLE` | Create a task in the CQL-backed kanban store |
| `frg task update <id>` | Update task status, assignee, priority, or body |
| `frg task get <id>` | Fetch a single task by ID |
| `frg task list [--status STATUS]` | List tasks; filter by status |
| `frg task link <parent> <child>` | Link two tasks, parent to child |
| `frg task unlink <parent> <child>` | Remove a task link |
| `frg task delete <id>... [--ids-from FILE] [--force] [--dry-run]` | Delete tasks; refuses a linked or commented task unless `--force`, a missing id is an error |
| `frg task comment <id> --body BODY` | Add a comment to a task |
| `frg task board` | Render the kanban board grouped by status |
| `frg checklist <action>` | Persistent workflow checklists with dependencies, leases, attempts, waiting gates, reviews, and scoring |
| `frg fmem-skill-ingest [--root <dir>]` | Ingest the SKILL.md catalog into ferrosa-memory as typed skill entities |

#### Pointing the board at a database

The task store resolves its CQL contact point in this order, first match wins:

1. an explicit `--cql-host` / `cql_host` argument
2. the `FORGE_CQL_HOST` environment variable
3. `cql_host` in the nearest `.forge/config.toml`, walking up from the working
   directory — use this to pin a repo to its own board
4. `cql_host` in `~/.config/forge.toml` — machine-wide, for when a database
   lives somewhere other than the default
5. the built-in default, `127.0.0.1:9042`

```toml
# ~/.config/forge.toml
cql_host = "127.0.0.1:47017"
```

Same schema as the project file, and it sits beside `~/.config/ferrosa-memory.toml`,
which forge already reads for its memory client settings.

The global layer exists because every other layer depends on **where forge is
run from**: an installer that provisions a database on a non-default port could
previously only reach forge by asking the user to export a variable or by
dropping a file into every repo they own. Anything else met
`connect to CQL ... Connection refused` against a database that was running fine.

#### The board's CQL login

The login resolves through the same layers, from the same files, first match
wins:

1. `FORGE_CQL_USERNAME` + `FORGE_CQL_PASSWORD_FILE` in the environment
2. `cql_username` + `cql_password_file` in the nearest `.forge/config.toml`
3. `cql_username` + `cql_password_file` in `~/.config/forge.toml`
4. the built-in development credential, `ferrosa_admin`, with the password
   Ferrosa seeds for it in `FERROSA_MODE=development`

```toml
# ~/.config/forge.toml
cql_host = "127.0.0.1:9042"
cql_username = "ferrosa_admin"
cql_password_file = "/Users/me/.ferrosa/config/cql-admin.secret"
```

`cql_password_file` is a **path** to a file holding only the password (a
trailing newline is trimmed); a relative path is resolved against the directory
of the config file that names it. Keep it `chmod 600`: a file readable by group
or other is used, with a warning. A password file that is missing, unreadable or
empty is an error naming the file, and a layer that sets the username without
the password file (or the reverse) is an error naming the layer. There is no key
for the password itself: `cql_password` in a config file is refused.

Every connect or login failure names which setting supplied the host and which
supplied the credential, and the role, for example
`... -- host 127.0.0.1:9042 from /Users/me/.config/forge.toml; role ferrosa_admin from /Users/me/.config/forge.toml`,
or `no config found, used built-in defaults: host 127.0.0.1:9042, built-in development credential ferrosa_admin`.
The password is never printed.

### Google Sheets sync

Two-way sync between a Google Sheet of bugs and the CQL task board. See [Google Sheets sync](#google-sheets-sync-1) for setup.

| Command | Description |
|---------|-------------|
| `frg sheet auth <alias>` | Run the one-time Google OAuth consent flow and cache a refresh token |
| `frg sheet pull <alias> [--dry-run]` | Upsert open sheet rows into the task board (idempotent, never-move-backward) |
| `frg sheet push <alias> <row_id> [--status S] [--fix-ver V] [--notes N] [--dry-run]` | Write status/fix-version/resolution-notes back to the row's own cells |

### Language-specific toolchain wrappers

These are the stack-detected MCP tools (tier 2). Each parses native output into
structured JSON with error locations, warning counts, and an actionable `hint`
field on failure. An agent passes the values below as the tool's `command`
argument. From a shell, run the toolchain's own command through `frg run`, for
example `frg run cargo fmt --check`.

| MCP tool | `command` values |
|----------|------------------|
| `cargo` | `build`, `check`, `test`, `clippy`, `fmt_check` |
| `go_tools` | `build`, `test`, `vet`, `fmt_check`, `mod_tidy` |
| `dotnet` | `build`, `test`, `format_check` |
| `npm_tools` | `test`, `typecheck`, `lint`, `format_check`, `deps`, `build`, `audit` |
| `python_tools` | `test`, `lint`, `format_check`, `deps`, `typecheck` |
| `mix_compile`, `mix_test`, `mix_format_check`, `mix_deps` | One tool per command, with no `command` argument |

Every `frg run [--tee] [--list-filters] -- <cmd>` invocation ends with exactly one
status line on stderr, independent of the (sometimes empty) filtered stdout:

```
frg: ok exit=0 ms=12345 filter=cargo_test cmd="cargo test -p x"
frg: FAIL exit=101 ms=842 filter=build cmd="cargo build"
```

`lock_wait=yes` is appended when the raw output contained cargo's "Blocking
waiting for file lock on build directory" / "...on package cache" message, so
a lock wait isn't misread as a hang. `raw=<path>` is appended instead of a
separate line when `--tee` saved the raw output on failure. Set
`FRG_RUN_STATUS=0` to suppress the line for scripts that need clean stderr.

### Analytics and hooks

| Command | Description |
|---------|-------------|
| `frg gain [--json]` | Show token savings analytics since last reset |
| `frg analytics [--json]` | Detailed filter analytics per tool |
| `frg clear-analytics` | Reset analytics counters |
| `frg discover [dir]` | Scan project and suggest forge optimization opportunities |
| `frg init --global [--uninstall\|--show]` | Install, remove, or inspect the Claude Code hook configuration |
| `frg hook` | Claude Code hook handler: reads the hook event as JSON on standard input, and before a `Read` of a very large file suggests `frg digest` or `frg excerpt` |
| `frg context [--session ID] [--clear]` | Show or clear tracked files and symbols for an agent session |
| `frg context-check [dir]` | Report available ferrosa-memory context for a project |
| `frg tool-aliases [--format FORMAT]` | Return the alias map for tool name mismatches between callers and forge |
| `frg --version` | Print installed frg version |

---

## MCP tools

The MCP server exposes Forge's agent-facing functionality directly to MCP clients. Use `frg --mcp` for stdio clients, or run `frg --mcp-http --mcp-http-addr 127.0.0.1:9977` to expose a Streamable HTTP endpoint at `POST /mcp`.

Forge supports the draft `2026-07-28` MCP discovery/result shape: `server/discover`, `resultType: "complete"`, server identity in result `_meta`, `outputSchema` on advertised tools, and cache metadata on `tools/list`. The HTTP endpoint requires the draft mirror headers (`MCP-Protocol-Version`, `Mcp-Method`, and `Mcp-Name` for `tools/call`, holding the tool name either plain or wrapped as `=?base64?<Base64 of the name>?=`), requires `params._meta` on every request to carry `io.modelcontextprotocol/protocolVersion` and `io.modelcontextprotocol/clientCapabilities`, validates `Origin`, returns `405` for legacy GET/DELETE MCP endpoint traffic, and rejects client JSON-RPC response objects.

Tools are split into two tiers:

**Tier 1 — always visible:** core analysis, log processing, code quality, architecture, ingestion, task management.

**Tier 2 — stack-detected:** language toolchain wrappers appear only when the detected project stack matches (e.g., `cargo` only in Rust projects).

Each tool is advertised under the `frg_` namespace (see the CHANGELOG entry for
0.19.0), so a client that prefixes the server shows them as
`mcp__forge__frg_<name>`. Every earlier spelling still resolves — the pre-rename
name, the `frg.` display form, and the fully qualified
`mcp__forge__frg_<name>` — so a saved permission rule or a configured harness
keeps working.

| MCP tool | Maps to |
|----------|---------|
| `frg_detect` | `frg project-detect` |
| `frg_summary` | `frg project-detect --summary` |
| `frg_find` | `frg lookup` |
| `frg_outline` | `frg outline` |
| `frg_deps` | `frg dep-tree` |
| `frg_digest` | `frg digest` |
| `frg_excerpt` | `frg excerpt` |
| `frg_glob` | `frg glob` |
| `frg_grep` | `frg grep` — bounded content search |
| `frg_smells` | `frg smell-detect` |
| `frg_complexity` | `frg cognitive-complexity` |
| `frg_format` | `frg format-fix` |
| `frg_gitlog` | git status / log / diff (structured) |
| `frg_list` | list all available forge tools |
| `frg_aliases` | `frg tool-aliases` |
| `frg_version` | `frg --version` |
| `frg_probe` | `frg mcp-probe` |
| `frg_tests` | `frg test-summary` |
| `frg_logs` | `frg log-distill` |
| `frg_diff` | `frg diff-filter` |
| `frg_lint` | `frg lint-dedup` |
| `frg_watch` | `frg log-monitor` |
| `frg_coverage` | `frg coverage-gate` |
| `frg_docs` | `frg doc-coverage` |
| `frg_concurrency` | `frg concurrency-scan` |
| `frg_materialize` | `frg materialization-scan` |
| `frg_dsm` | `frg dsm` |
| `frg_dead_code` | `frg dsm dead-code` |
| `frg_merge` | `frg merge-check` |
| `frg_schema` | `frg schema-diff` |
| `frg_api_diff` | `frg api-diff` |
| `frg_threats` | `frg threat-scan` |
| `frg_fail_loud` | `frg fail-loud-scan` |
| `frg_secrets` | `frg secret-scan` |
| `frg_deps_audit` | `frg deps-audit` |
| `frg_todos` | `frg todo-extract` |
| `frg_checklist` | `frg checklist` |
| `frg_skills` | `frg fmem-skill-ingest` |
| `frg_mermaid` | `frg mermaid-validate` |
| `frg_ingest` | `frg ingest` |
| `frg_ingest_url` | `frg ingest-url` |
| `frg_ingest_paper` | `frg ingest-paper` |
| `frg_corpus` | `frg corpus` |
| `frg_fetch` | `frg fetch-url` |
| `frg_web` | `frg web-search` |
| `frg_board` | `frg task board` |
| `frg_tasks` | `frg task list` |
| `frg_task` | `frg task get` |
| `frg_task_create` | `frg task create` |
| `frg_task_update` | `frg task update` |
| `frg_comment` | `frg task comment` |
| `frg_link` / `frg_unlink` | `frg task link` / `unlink` |
| `frg_sheet_auth` / `_pull` / `_push` | `frg sheet auth` / `pull` / `push` |
| `ingest_paper` | `frg ingest-paper` |
| `ingest_corpus` | `frg ingest-corpus` |
| `task_create` | `frg task create` |
| `task_update` | `frg task update` |
| `task_get` / `task_list` | `frg task get` / `frg task list` |
| `task_link` / `task_unlink` / `task_comment` | `frg task link` / `frg task unlink` / `frg task comment` |
| `task_board` | `frg task board` |
| `sheet_auth` | `frg sheet auth` |
| `sheet_pull` | `frg sheet pull` |
| `sheet_push` | `frg sheet push` |
| `cargo` (tier 2) | `frg run cargo` |
| `clippy` (tier 2) | `frg run cargo clippy` |
| `go_tools` (tier 2) | `frg run go` |
| `dotnet` (tier 2) | `frg run dotnet` |
| `npm_tools` (tier 2) | `frg run npm` |
| `python_tools` (tier 2) | `frg run python` |
| `mix_*` (tier 2) | `frg run mix` |

---

## Google Sheets sync

Drive development from a Google Sheet of bugs: pull open rows into the CQL task
board, work them, and push fix status back to the sheet — writing only the
columns you designate, never touching the owner's other cells. Useful when a
client or QA team files bugs in a spreadsheet they own and you want an agentic
loop over them.

### One-time setup

1. **Create a Google OAuth client.** In the
   [Google Cloud Console](https://console.cloud.google.com/): *APIs & Services →
   enable the **Google Sheets API** → Credentials → Create credentials → OAuth
   client ID → Application type: **Desktop app*** → download the
   `client_secret.json`.
2. **Point forge at it** via env var (or `[google] client_secret_path` in
   `.forge/config.toml`):
   ```sh
   export FORGE_GOOGLE_OAUTH_CLIENT=/path/to/client_secret.json
   ```
3. **Write a per-sheet mapping** at `.forge/sheets/<alias>.toml` — copy and edit
   [`crates/sheet-sync/examples/spoton-qa.toml`](crates/sheet-sync/examples/spoton-qa.toml).
   It declares the `spreadsheet_id`, `tab`, the `id_column` (the sheet's stable
   per-row id), a header→field `[columns]` map, the `writable` columns (the only
   ones `push` may ever write), a `status_map` (sheet status → task status), and
   the `dev_writable_status` / `terminal_status` sets that drive the write-back
   handoff. Top-level array keys must appear **before** the `[columns]` /
   `[status_map]` tables (a TOML rule). Add `.forge/` to your project's
   `.gitignore` to keep your real ids and mappings out of the repository.
4. **Authorize once** — opens a browser consent page and caches a refresh token
   under `~/.config/forge/sheet-sync/` (stored `0600`, never logged):
   ```sh
   frg sheet auth <alias>
   ```
   The OAuth scope is limited to `spreadsheets`.

### Headless auth (service account)

For agents/CI, or anyone who'd rather skip the browser consent flow
entirely: run
[`crates/sheet-sync/examples/provision-service-account.sh`](crates/sheet-sync/examples/provision-service-account.sh)
(requires `gcloud`, already logged in) to create a Google service account
and download its key JSON, then **share the target Google Sheet with the
printed service-account email as Editor** — a fresh service account has no
access to anything until you do this. Point forge at the key —
`export FORGE_GOOGLE_SERVICE_ACCOUNT=/path/to/sa-key.json` (or
`[google] service_account_path` in `.forge/config.toml`) — and skip
`frg sheet auth` entirely: it's a no-op once a service account is
configured, and `frg sheet pull`/`push` mint tokens directly, no browser
required.

### Workflow

```sh
frg sheet pull <alias> --dry-run     # preview what would import
frg sheet pull <alias>               # upsert open rows into the task board
# ...pick a task, fix the bug, then:
frg sheet push <alias> <row_id> \
    --status "In Progress" --fix-ver "<git sha on demo | version tag on prod>" \
    --notes "what was done" --dry-run          # preview the exact cell diff
frg sheet push <alias> <row_id> --status "In Progress" --fix-ver "abc1234" --notes "..."
```

`pull` is idempotent — keyed by the sheet's row id, tracked in a sidecar
`.forge/sheets/<alias>.state.toml` — and never moves a task backward. The task
board is the CQL store (`FORGE_CQL_HOST`, same as `frg task`).

### Write-back safety

- Only the configured `writable` columns are ever written — enforced in the
  planner **and** re-checked at the write boundary.
- Rows are matched by normalized id; **duplicate ids, or duplicate mapped-header
  text, fail loud** rather than risk writing the wrong cell.
- Status is only ever advanced to a **dev-owned** value (e.g. *In Progress*, *In
  Review*, *Fixed - Needs Verification*); client-owned or terminal states (*New*,
  *Verified/Closed*, *Won't Fix*, …) are never overwritten. `fix_ver` and
  resolution notes are always yours to write.
- `--dry-run` on both commands prints the effect and writes nothing.

## PDF ingestion

`frg ingest-paper` accepts:

- arxiv URLs (e.g. `https://arxiv.org/abs/2310.01234`)
- DOI links (`doi:10.xxxx/yyyy`)
- Semantic Scholar links
- bioRxiv / medRxiv / PubMed URLs
- IEEE / ACM URLs (opens browser for paywalled access)
- Generic web URLs
- **Local PDF files** (full structured extraction)

For local PDFs, the pipeline does structured extraction, comparable in intent to [Docling](https://github.com/DS4SD/docling). It needs the `pdftotext` command from Poppler on your `PATH` (`brew install poppler` on macOS); without it, `ingest-paper` stops with an error.

### What it extracts

The `crates/ingest/src/pdf/` module provides a typed element taxonomy and XY-Cut++ reading-order reconstruction:

| Element type | What it captures |
|-------------|-----------------|
| `Heading` | Section headings with depth level (1 = title, 2 = section, 3 = subsection, …) |
| `Paragraph` | Body text blocks with bounding box and font metadata |
| `Table` | Tabular content with detected row/column shape |
| `List` | Bulleted or numbered list items |
| `Image` | Figure regions (bounding box only; no raster content) |
| `Caption` | Figure and table captions |
| `Formula` | Mathematical expressions |
| `HeaderFooter` | Running headers and footers (filtered from body) |
| `Watermark` | Background watermarks (filtered from body) |

Each element carries: page number, bounding box (left/bottom/right/top), text content, font name, font size, heading depth, and for tables, detected row/column count.

### Reading order

The `reading_order.rs` module implements **XY-Cut++**: it recursively bisects the page's bounding-box tree, first horizontally then vertically, to recover logical reading order from spatial layout. This correctly handles multi-column academic papers where a naïve top-to-bottom scan would interleave columns.

### What gets ingested into ferrosa-memory

After extraction, `ingest-paper` writes to ferrosa-memory:

- **Document entity** — title, authors, abstract, year, DOI/URL
- **Person entities** — one per author with affiliation
- **Section entities** — heading hierarchy with depth, linked via `contains` edges
- **Concept entities** — key terms extracted from abstract and section headings
- **Typed edges** — `wrote` (author→paper), `references`, `discusses`, `affiliated_with`, `contains` (paper→section)

### Compared to Docling

| Capability | forge `ingest-paper` | Docling |
|-----------|---------------------|---------|
| Reading order reconstruction | XY-Cut++ | DiT layout model + XY-Cut |
| Table detection | Row/col shape heuristics | Table Transformer (ML) |
| Formula handling | Type-tagged, not rendered | MathML export |
| Output target | ferrosa-memory knowledge graph | JSON / Markdown / Docling Doc |
| Image content | Bounding box only | Image export |
| OCR | No (text-layer PDFs only) | Yes (Tesseract / EasyOCR) |

If you need OCR'd PDFs or ML-quality table extraction, pre-process with Docling and ingest the Markdown output via `frg ingest-url` or a direct ferrosa-memory `smart_ingest` call.

---

## Project structure

```
crates/
  cli/          frg binary — subcommand dispatch, MCP server, hook runner
  ingest/       Ingestion pipelines
    src/
      pdf/        PDF structured extraction (element.rs, reading_order.rs, processors/)
      paper.rs    Academic paper ingestion orchestrator
      corpus.rs   Corpus markdown distillation ingestion
      url.rs      Web page fetching and ingestion
      graph_loader.rs  Code graph → ferrosa-memory loader
      lsp.rs      LSP-backed symbol resolution
      descriptions/   LLM-backed entity description generation
      skill_ingest/   SKILL.md catalog ingestion
  tasks/        CQL-backed task store (TaskStore, schema, MCP tools)
hooks/          Claude Code hook scripts
specs/          Architecture decision records and feature specs
docs/           Extended documentation
```

## Development

```sh
git clone https://github.com/ferrosadb/forge.git
cd forge
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --all-targets
```

Before opening a PR or release, use `cargo fmt --all -- --check` rather than
the mutating formatter command above. CI ([`ci.yml`](.github/workflows/ci.yml))
runs format checking, clippy, build, and tests. All commands must be run from
the repository root — the workspace root for this crate tree.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security reports should follow [SECURITY.md](SECURITY.md).

## License

Apache-2.0. See [LICENSE](LICENSE).

### Code exploration over MCP

Start Forge in the repository you want to inspect. `frg_code_explore` shows
snapshot status and the available operations. Clients can request the extended
catalog with `tools/list` and `include_all: true` in params.

Run `frg ingest /path/to/checkout --dry-run` to preview detection without
publishing. A Cargo manifest or supported source file selects the code index.
Remove `--dry-run` to publish to the configured Forge CQL destination.
The canonical checkout path identifies the project. Run Forge from the same
checkout to query it. The MCP equivalent is `frg_ingest` with a `path`.
Use `--entities` (MCP `entities: true`) for the memory entity loader, including
mixed documentation and scoped MCP, session or tenant requests. Index failures
are reported without falling back to a different destination.

* Run `frg_code_index` with `{"confirm":true}` to create or refresh a snapshot.
  This writes symbol names, relative paths, line numbers and call sites to
  `agent_memory.forge_code_v1` on the configured Ferrosa database. Check the
  destination before indexing private code. No source bodies are stored.
* Pass `{"symbol":"parse"}` to `frg_code_explore`, `frg_code_callers`,
  `frg_code_callees` or `frg_code_impact`. For `frg_code_path`, also pass
  `"target"` with the destination symbol.

Snapshots are scoped to a workspace path, expire and need an explicit refresh
after edits. Syntax supplies unqualified name candidates. Verify matches
at the source, especially for trait methods and shared names. Ignored files,
parse failures and scan limits can leave gaps. Check skipped file counts and
truncation flags before concluding that there are no callers.

Use qualified paths like `parser::parse` or `Reader::load` to narrow the
results. Definitions and call sites report `qualified` when known. Reindex
older snapshots to populate this information. Path and impact queries stop
at unresolved or ambiguous intermediate names and mark the result partial.
The scanner uses syn for Rust and Tree-sitter for other languages. It cannot
resolve arbitrary imports, macro expansion or dynamic dispatch.

For a small edit, request `frg_code_explore` with
`{"symbol":"parser::parse","sites_only":true,"limit":50}`. Check the returned
file and line candidates against the working tree. Partial or ambiguous
results need further inspection. The scanner recognizes expression arguments
in assert, assert_eq and assert_ne, without executing macros.

An explicit reindex hashes the workspace and reparses only changed source files.
A private, rebuildable SQLite cache under the OS cache directory
(`forge/code/<workspace>`) holds per-file index metadata, never source text.
Forge streams merged symbols to Ferrosa and publishes a new snapshot only
after all writes succeed. An unchanged scan reuses the current snapshot.
Linked Git checkouts can share a frozen first snapshot, including its local
edits. Forge compares the whole resolved symbol against that snapshot and
publishes only differences and explicit removals. Each checkout has its own
head. A new baseline may be written when the old one ages out.

### Live code and worktree statistics

Use `frg code-stats --repository --dir /path/to/checkout` for the indexed
snapshot plus current Git information. Git comparisons use local refs without
fetching. Churn counts non-merge commits touching each source path in the last
7 days, 30 days and all available history. Renames count as separate paths.
The inventory returns up to 200 worktrees with the current one first.

The index recognizes Rust, C, C++, C#, Python, Java, Go, Swift, JavaScript,
TypeScript, JSX, TSX, Elixir, Scala including Chisel, Verilog and SystemVerilog.
Partial parse counts indicate files where the parser recovered from a syntax error.
Churn ranks only source paths still included in the checkout.

Put Git-style patterns in `.forgeignore` at the project root or in a
subdirectory. For example, to skip generated files and keep one fixture:

```gitignore
/generated/
fixtures/*.py
!fixtures/reference.py
```

Run `frg ingest .` after editing the rules. A running worktree watcher
also refreshes on changes to the file. Refresh removes excluded paths
from the current code graph, metrics and duplicate candidates, even
when no sources remain. Removing a rule restores matching files on the
next refresh. Source files, Git tracking and historical snapshots are
untouched. Each separately indexed checkout has its own current snapshot.

Generate test coverage using the project's test suite before indexing.
Forge reads the newest local `lcov.info` or `coverage/lcov.info`. A suite
without its own report can use the reports in direct Git checkouts. The
report date is the local file modification time. Check revision alignment
before making decisions. Missing coverage stays unknown.

Graph totals and reference rankings include occurrences beyond the 256-site
detail limit. Truncated symbol records still require local inspection.

File complexity estimates count functions and decisions for cyclomatic
complexity and weight control flow by nesting for cognitive complexity.
Risk ranks files scoring at least 15 and below 90% line coverage by score
times uncovered fraction. The existing Rust function diagnostics are separate.

### Complete local streams

Refresh with `frg ingest .` on the host first. `frg code-stats --stream`
writes newline-delimited JSON from the matching local index. The dashboard
is a preview. The stream continues to the last row. If the underlying
revision changes, discard partial output and restart the request.

```sh
frg code-stats --stream duplicates
frg code-stats --stream sites --symbol parse
frg code-stats --stream files
frg code-stats --stream functions
frg code-stats --stream smells
frg code-stats --stream churn
frg code-stats --stream worktrees
```

Omit `--symbol` to stream every definition, caller and callee. Sites are
per-file candidates before workspace name resolution. Functions and smells
are Rust diagnostics. Files include all indexed languages and local LCOV
when available. Churn and worktrees use local Git state.

`frg_code_duplicates` returns the first page with a total. For subsequent
pages pass the returned snapshot and increment offset by the number of
candidates received. The CLI accepts `--clone-offset` for the same pages.
Every eligible occurrence participates, including all pairs within exact
groups. Candidates require five lines, 40 tokens and 12 distinct shingles.
Exact pairs share a source digest. Near pairs require at least 75% token
length agreement and 75% estimated similarity of identifier-normalized
five-token shingles. Blocks bound working memory without excluding matches
between blocks. Similarity is a heuristic. Review both locations before editing.

Run `frg worktrees` for a local Git inventory or add `--live` for updates.
Shared paths indicate possible editing conflicts. Verify branch contents
and untracked files before any manual cleanup. Forge never removes a checkout.
The tier-one `frg_code_explore` tool accepts `{"worktrees":true}` for a compact view.

Run `frg worktrees --watch --confirm` to publish the current checkout's
structural metadata to your configured Ferrosa database. Adding `--all`
includes current and future linked worktrees until the process exits.
This can include uncommitted symbol names and paths. Native file events
trigger coalesced scans and a periodic scan reconciles missed changes.
A checkout permits one watcher at a time. Stop with Ctrl-C.

Use `frg code-stats --live` from the checkout root to read graph totals,
ranked Rust functions and file-level smell counts. Add `--symbol module::name`
for candidate definitions and call sites. Remove `--live` for one JSON record.
Counts reflect retained sites and can be capped. Complexity scores of at least
20 count as high, including severe scores of at least 40. Findings are review
hints, and detector matches can include fixtures and false positives. No
matched text is included in quality reports.

Pass a directory inside a checkout to `frg worktrees <dir>` to discover
its Git root and registered linked worktrees. Use `--graph` to show local
branches and up to 80 recent commits. Add `--focus branch` to check whether
a different local branch strictly contains that branch's tip. Merged status
uses the last fetched origin/main, then local main, origin/HEAD or master.
Refresh remote tracking refs separately if needed. With no recognized base
the graph is read-only.

After explicit review, `frg worktrees <dir> --graph --prune-confirmed NAME TIP TARGET_REF TARGET_OID`
rechecks the displayed containment and checkout status, then atomically
verifies the target, creates a local recovery ref and deletes the expected
local tip. Avoid concurrent checkout operations during pruning. To restore
a branch, use `git branch NAME RECOVERY_REF`. Remote branches, branch
configuration and worktree directories remain untouched.
