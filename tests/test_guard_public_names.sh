#!/bin/bash
# Tests for scripts/guard-public-names.sh. Each case builds a throwaway git
# repository, so the guard is exercised against real `git grep`, not a mock.
set -u
GUARD="$(cd "$(dirname "$0")/.." && pwd)/scripts/guard-public-names.sh"
fail=0
repo_with() {
  local d; d=$(mktemp -d)
  git -C "$d" init -q
  printf '%s\n' "$1" > "$d/file.txt"
  git -C "$d" add file.txt
  echo "$d"
}
expect() { # name want-exit content
  local d out rc
  d=$(repo_with "$3")
  out=$("$GUARD" "$d" 2>&1); rc=$?
  if [ "$rc" = "$2" ]; then echo "ok   $1"; else echo "FAIL $1: exit $rc, want $2"; echo "$out"; fail=1; fi
  rm -rf "$d"
}
O=ferrosadb   # apart from the names, so that the guard passes on this file
expect "a checkout of the public memory repository is allowed" 0 "          repository: $O/ferrosa-memory"
expect "a clone address of a public repository is allowed"     0 "git clone https://github.com/$O/forge.git x"
expect "a name at the end of a sentence is allowed"            0 "See https://github.com/$O/ferrosa."
expect "a page of a public repository is allowed"              0 "https://github.com/$O/ferrosa/releases"
expect "the Homebrew name of the tap is allowed"               0 "brew install $O/tap/forge"
expect "another owner is not looked at"                        0 "https://github.com/someone/else"
expect "an unknown repository is refused"                      1 "https://github.com/$O/not-published"
expect "a clone address of an unknown repository is refused"   1 "git clone https://github.com/$O/not-published.git"
expect "a longer name that starts like a public one is refused" 1 "$O/ferrosa-memory_tools"
expect "a private twin of a public repository is refused"      1 "$O/ferrosa-memory-""private"
expect "a private name without the owner is refused"           1 "in step with ferrosa-memory-""private"
expect "one bad name next to a good one is refused"            1 "$O/forge and $O/not-published"
d=$(mktemp -d); "$GUARD" "$d" >/dev/null 2>&1; rc=$?; rm -rf "$d"
if [ "$rc" = 2 ]; then echo "ok   a non-checkout cannot be scanned (exit 2)"; else echo "FAIL non-checkout: exit $rc, want 2"; fail=1; fi
exit $fail
