#!/usr/bin/env bash
# The release archive must carry plugin/ (t_66745c8e, DT-97).
#
# ferrosa-installer copies <forge release>/plugin into the macOS package as the
# forge harness plugin. No forge release ever carried it, so every installer
# package shipped with no forge plugin and set up no harness. These cases run
# scripts/stage-release-archive.sh against throwaway source trees.
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
stage="$here/scripts/stage-release-archive.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }

# A source root shaped like this repo: a binary, README, LICENSE, plugin/.
make_src() { # dir with_plugin(yes|no|partial)
    local src="$1"
    mkdir -p "$src/bin"
    printf '#!/bin/sh\necho frg\n' >"$src/bin/frg-built"
    chmod 755 "$src/bin/frg-built"
    echo readme >"$src/README.md"
    echo license >"$src/LICENSE"
    case "$2" in
        yes|partial)
            mkdir -p "$src/plugin/.claude-plugin" "$src/plugin/forge/.claude-plugin"
            echo '{}' >"$src/plugin/.claude-plugin/marketplace.json"
            echo '{}' >"$src/plugin/forge/.claude-plugin/plugin.json"
            if [ "$2" = yes ]; then
                mkdir -p "$src/plugin/.agents/plugins"
                echo '{}' >"$src/plugin/.agents/plugins/marketplace.json"
            fi
            ;;
    esac
}

# 1. The whole plugin tree lands at the archive root, beside frg.
make_src "$work/ok" yes
if out="$(bash "$stage" "$work/ok" "$work/ok/bin/frg-built" "$work/ok-pkg" 2>&1)" \
    && [ -x "$work/ok-pkg/frg" ] && [ -f "$work/ok-pkg/README.md" ] && [ -f "$work/ok-pkg/LICENSE" ] \
    && [ -f "$work/ok-pkg/plugin/.claude-plugin/marketplace.json" ] \
    && [ -f "$work/ok-pkg/plugin/.agents/plugins/marketplace.json" ] \
    && [ -f "$work/ok-pkg/plugin/forge/.claude-plugin/plugin.json" ]; then
    pass "a complete plugin tree is staged at the archive root"
else
    fail "a complete plugin tree is staged at the archive root: $out"
fi

# 2. No plugin/ at all: refused, by name, and nothing half-staged is left.
make_src "$work/none" no
if out="$(bash "$stage" "$work/none" "$work/none/bin/frg-built" "$work/none-pkg" 2>&1)"; then
    fail "a source tree with no plugin/ was staged anyway"
elif printf '%s' "$out" | grep -q "has no plugin/" && [ ! -e "$work/none-pkg/frg" ]; then
    pass "no plugin/ fails the staging, naming plugin/, staging nothing"
else
    fail "no plugin/ failed without naming it, or left a partial package: $out"
fi

# 3. An incomplete marketplace (no .agents/plugins/marketplace.json) is refused.
make_src "$work/partial" partial
if out="$(bash "$stage" "$work/partial" "$work/partial/bin/frg-built" "$work/partial-pkg" 2>&1)"; then
    fail "an incomplete plugin tree was staged anyway"
elif printf '%s' "$out" | grep -q ".agents/plugins/marketplace.json"; then
    pass "an incomplete plugin tree fails, naming the missing file"
else
    fail "an incomplete plugin tree failed without naming the missing file: $out"
fi

# 4. This repo's own plugin/ passes, so the real release can be staged.
if out="$(bash "$stage" "$here" "$work/ok/bin/frg-built" "$work/repo-pkg" 2>&1)" \
    && [ -f "$work/repo-pkg/plugin/forge/.claude-plugin/plugin.json" ]; then
    pass "this repository's plugin/ stages"
else
    fail "this repository's plugin/ does not stage: $out"
fi

# 5. The release workflow (which the nightly dispatches) packages through the
#    script, and checks the built archive itself carries plugin/.
wf="$here/.github/workflows/release.yml"
if grep -q "scripts/stage-release-archive.sh" "$wf" \
    && grep -q "plugin/.claude-plugin/marketplace.json" "$wf"; then
    pass "release.yml packages through stage-release-archive.sh and checks the archive"
else
    fail "release.yml does not package through stage-release-archive.sh and check the archive"
fi

[ "$fails" -eq 0 ] || { echo "$fails failed"; exit 1; }
echo "all passed"
