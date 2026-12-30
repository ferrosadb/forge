#!/bin/bash
# guard-public-names.sh: fail if a tracked file names a repository that is not
# public.
#
# This repository is public. A link to a repository that readers cannot open is
# of no use to them, and it gives away what is not published. Every repository
# of the owner `ferrosadb` that a tracked file names must be in the list below,
# and no name may end in `-private`. When another repository becomes public, add
# it here.
#
#   scripts/guard-public-names.sh            # this repository
#   scripts/guard-public-names.sh DIR        # another checkout
#
# Exit 0 clean, 1 on any such name, 2 if it cannot scan.
set -u
ROOT="${1:-.}"
git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1 \
  || { echo "guard-public-names: $ROOT is not a git checkout" >&2; exit 2; }

# `tap` is how Homebrew writes the repository homebrew-tap.
PUBLIC='ferrosa|ferrosa-memory|forge|ferrosa-hermes|homebrew-tap|tap|ferrosa-docs|scylla-rust-driver|ferrosa-nosqlbench'

# A name is letters, digits, `_`, `-` and inner dots, without a `.git` ending.
names=$(git -C "$ROOT" grep -nIoE \
  -e 'ferrosadb/[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*' \
  -e 'ferrosa[A-Za-z0-9_-]*-private' -- . 2>&1)
rc=$?
if [ "$rc" -gt 1 ]; then
  echo "guard-public-names: git grep failed: $names" >&2
  exit 2
fi
violations=$(printf '%s\n' "$names" \
  | grep -vE ":[0-9]+:ferrosadb/($PUBLIC)(\.git)?\$" | grep -v '^$')

if [ -z "$violations" ]; then
  echo "guard-public-names: clean, every repository named here is public"
  exit 0
fi
echo "guard-public-names: these repositories are not in the public list of this script:" >&2
printf '%s\n' "$violations" | sed 's/^/  /' >&2
exit 1
