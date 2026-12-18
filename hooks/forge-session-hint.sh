#!/bin/bash
# forge-session-hint.sh — SessionStart hook.
#
# Injects a short reminder that the forge MCP server is available and
# enumerates the token-saving tools worth preferring over raw bash.
# Runs on session start, resume, clear, and compact.
#
# Installed by setup.sh into:
#   ~/.claude/hooks/forge-session-hint.sh                (global)
#   <project>/.claude/hooks/forge-session-hint.sh         (per-project)
#
# Exits 0 always. Outputs additionalContext JSON on stdout for Claude
# Code to merge into session context.

set -u

if ! command -v jq >/dev/null 2>&1; then
  exit 0
fi

# Only emit the hint if forge is actually reachable — no point telling
# Claude to use a server that isn't running.
if ! command -v frg >/dev/null 2>&1; then
  exit 0
fi

MSG=$(cat <<'EOF'
forge MCP server is available. Prefer these tools over raw bash for the listed operations (structured JSON, big token savings):

- Tests  →  mcp__forge__frg_tests    (cargo/pytest/jest/go/mix)
- Search →  mcp__forge__frg_grep     (bounded content search: file:line rows, capped)
- Builds →  mcp__forge__frg_logs     (cargo build, tsc, mix compile)
- Lints  →  mcp__forge__frg_lint      (clippy, eslint, ruff, golangci)
- Logs   →  mcp__forge__frg_watch     (live)  /  frg_logs (post-hoc)
- TODOs  →  mcp__forge__frg_todos    (with git blame, staleness)
- Secrets→  mcp__forge__frg_secrets     (AWS/GCP/GitHub/Stripe/JWT/keys)
- Deps   →  mcp__forge__frg_deps_audit      (offline CVE + supply-chain DB)
- Threats→  mcp__forge__frg_threats     (STRIDE pattern catalog)
- Concur →  mcp__forge__frg_concurrency
- Mermaid→  mcp__forge__frg_mermaid  (before writing diagrams)
- Schema →  mcp__forge__frg_schema     (SQL/CQL/Cypher breaking diff)
- API    →  mcp__forge__frg_api_diff  (public surface diff)
- DSM    →  mcp__forge__frg_dsm             (architecture analysis)
- Outline→  mcp__forge__frg_outline / frg_digest
- Project→  mcp__forge__frg_detect / frg_summary
- Smells →  mcp__forge__frg_smells
- Docs   →  mcp__forge__frg_docs
- Git    →  mcp__forge__frg_gitlog
- State  →  mcp__forge__frg_checklist  (persistent workflow state)

Full mapping: specs/hooks-integration.md
EOF
)

jq -n --arg msg "$MSG" '{
  "hookSpecificOutput": {
    "hookEventName": "SessionStart",
    "additionalContext": $msg
  }
}'

exit 0
