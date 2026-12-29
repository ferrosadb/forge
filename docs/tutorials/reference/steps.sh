#!/usr/bin/env bash
# The commands of reference.adoc, in page order. CI runs these regions.

# tag::path[]
export PATH="$HOME/.local/bin:$PATH"
# end::path[]

# tag::quiet[]
FRG_RUN_STATUS=0 frg run -- echo hello
# end::quiet[]

# tag::filters-write[]
case "$(uname -s)" in
  Darwin) settings="$HOME/Library/Application Support/forge" ;;
  *)      settings="$HOME/.config/forge" ;;
esac
mkdir -p "$settings"
cat > "$settings/filters.toml" <<'EOF'
[[filter]]
name = "test-summary"
patterns = ["run-tests.sh"]
EOF
# end::filters-write[]

# tag::filters-check[]
frg run --list-filters | python3 -c '
import json, sys
first = json.load(sys.stdin)["filters"][0]
print(first["name"], first["patterns"])'
# end::filters-check[]
