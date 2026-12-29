#!/usr/bin/env bash
# The commands of code-index.adoc, in page order. CI runs these regions.

# tag::path[]
export PATH="$HOME/.local/bin:$PATH"
# end::path[]

# tag::preview[]
cd ~/forge-shop
frg --pretty ingest . --dry-run
# end::preview[]

# tag::index[]
frg --pretty ingest .
# end::index[]

# tag::callers[]
frg code-stats --stream sites --symbol apply_discount
# end::callers[]

# tag::files[]
frg code-stats --stream files
# end::files[]

# tag::churn[]
frg code-stats --stream churn
# end::churn[]

# tag::ignore[]
echo "/tests/" > .forgeignore
frg --pretty ingest .
frg code-stats --stream files
# end::ignore[]
