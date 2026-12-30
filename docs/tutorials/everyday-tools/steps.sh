#!/usr/bin/env bash
# The commands of everyday-tools.adoc, in page order. CI runs these regions.

# tag::path[]
export PATH="$HOME/.local/bin:$PATH"
# end::path[]

# tag::project[]
mkdir -p ~/forge-shop/tests
cd ~/forge-shop
cat > pricing.py <<'EOF'
"""Price calculations for a small shop."""


class Cart:
    """Items a customer wants to buy."""

    def __init__(self):
        self.lines = []

    def add(self, name, price, quantity=1):
        """Add a product to the cart."""
        self.lines.append((name, price, quantity))

    def total(self):
        """Return the sum of all lines."""
        return sum(price * quantity for _, price, quantity in self.lines)


def apply_discount(total, percent):
    """Take a percentage off a total."""
    # TODO: refuse a percent above 100
    return total - percent


def load_rate(path):
    """Read an exchange rate from a file."""
    try:
        with open(path) as handle:
            return float(handle.read())
    except Exception:
        pass
EOF
cat > tests/test_pricing.py <<'EOF'
from pricing import Cart, apply_discount


def test_total_adds_every_line():
    cart = Cart()
    cart.add("tea", 4, 2)
    cart.add("cup", 10)
    assert cart.total() == 18


def test_discount_is_a_percentage():
    assert apply_discount(200, 10) == 180
EOF
printf '.venv/\n__pycache__/\n.pytest_cache/\n' > .gitignore
# end::project[]

# tag::commit[]
git init -q
git add .
git -c user.name="Demo" -c user.email=demo@example.com commit -q -m "First version"
# end::commit[]

# tag::pytest[]
python3 -m venv .venv
.venv/bin/pip install -q pytest
# end::pytest[]

# tag::test-fails[]
frg --pretty run --tee -- .venv/bin/python -m pytest
# end::test-fails[]

# tag::fix[]
git apply <<'EOF'
--- a/pricing.py
+++ b/pricing.py
@@ -19,7 +19,7 @@
 def apply_discount(total, percent):
     """Take a percentage off a total."""
     # TODO: refuse a percent above 100
-    return total - percent
+    return total * (100 - percent) / 100
 
 
 def load_rate(path):
EOF
# end::fix[]

# tag::test-passes[]
frg --pretty run -- .venv/bin/python -m pytest
# end::test-passes[]

# tag::glob[]
frg glob '**/*.py'
# end::glob[]

# tag::grep[]
frg --pretty grep apply_discount tests
# end::grep[]

# tag::outline[]
frg --pretty outline pricing.py
# end::outline[]

# tag::excerpt[]
frg excerpt pricing.py:apply_discount
# end::excerpt[]

# tag::lookup[]
frg --pretty lookup load_rate
# end::lookup[]

# tag::diff[]
frg run -- git diff
# end::diff[]

# tag::todos[]
frg --pretty todo-extract .
# end::todos[]

# tag::fail-loud[]
frg --pretty fail-loud-scan .
# end::fail-loud[]

# tag::secrets[]
frg --pretty secret-scan .
# end::secrets[]

# tag::deps[]
echo "pytest==8.4.2" > requirements.txt
frg --pretty deps-audit .
# end::deps[]

# tag::schema[]
echo "CREATE TABLE orders (id int PRIMARY KEY, total int, note text);" > before.sql
echo "CREATE TABLE orders (id int PRIMARY KEY, total int);" > after.sql
frg --pretty schema-diff before.sql after.sql
# end::schema[]

# tag::gate[]
frg schema-diff before.sql after.sql > schema.json
python3 -c 'import json; raise SystemExit(json.load(open("schema.json"))["summary"]["breaking"] > 0)'
# end::gate[]
