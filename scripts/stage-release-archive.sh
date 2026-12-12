#!/usr/bin/env bash
# Stage one Unix release archive's contents (t_66745c8e, DT-97).
#
#     scripts/stage-release-archive.sh <source-root> <built-frg> <package-dir>
#
# Lays out, at the archive root: frg, README.md, LICENSE and plugin/ (the
# Claude Code / Codex marketplace ferrosa-installer copies into its package as
# the forge harness plugin). A source root with no plugin/, or with a plugin/
# that is not a complete marketplace, is an error: an archive without it ships
# an installer that sets up no harness, which is what every release before this
# one did. Everything is checked before anything is written.
set -euo pipefail

src="${1:?usage: $0 <source-root> <built-frg> <package-dir>}"
bin="${2:?usage: $0 <source-root> <built-frg> <package-dir>}"
pkg="${3:?usage: $0 <source-root> <built-frg> <package-dir>}"

[ -x "$bin" ] || { echo "error: no executable frg at $bin" >&2; exit 1; }
for f in README.md LICENSE; do
    [ -f "$src/$f" ] || { echo "error: $src has no $f" >&2; exit 1; }
done
[ -d "$src/plugin" ] || {
    echo "error: $src has no plugin/; the release would carry no forge harness plugin" >&2
    exit 1
}
for need in .claude-plugin/marketplace.json .agents/plugins/marketplace.json forge/.claude-plugin/plugin.json; do
    [ -f "$src/plugin/$need" ] || {
        echo "error: $src/plugin is not a complete marketplace: no $need" >&2
        exit 1
    }
done

mkdir -p "$pkg"
cp "$bin" "$pkg/frg"
cp "$src/README.md" "$src/LICENSE" "$pkg/"
cp -R "$src/plugin" "$pkg/plugin"
echo "staged frg, README.md, LICENSE and plugin/ in $pkg"
