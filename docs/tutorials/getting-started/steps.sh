#!/usr/bin/env bash
# The commands of getting-started.adoc, in page order. CI runs these regions.

# tag::choose[]
mkdir -p ~/forge-download
cd ~/forge-download
case "$(uname -s) $(uname -m)" in
  "Darwin arm64")  archive=frg-macos-aarch64.tar.gz ;;
  "Linux x86_64")  archive=frg-linux-x86_64.tar.gz ;;
  "Linux aarch64") archive=frg-linux-aarch64.tar.gz ;;
  *) echo "There is no Forge archive for $(uname -s) $(uname -m)" >&2; false ;;
esac
# end::choose[]

# tag::download[]
curl -fsSLO "https://github.com/ferrosadb/forge/releases/latest/download/$archive"
curl -fsSLO https://github.com/ferrosadb/forge/releases/latest/download/SHA256SUMS
# end::download[]

# tag::verify[]
if command -v sha256sum > /dev/null; then
  grep "$archive" SHA256SUMS | sha256sum -c -
else
  grep "$archive" SHA256SUMS | shasum -a 256 -c -
fi
# end::verify[]

# tag::unpack[]
mkdir -p ~/.local/bin
tar -xzf "$archive" -C ~/.local/bin ./frg
export PATH="$HOME/.local/bin:$PATH"
frg --version
# end::unpack[]

# tag::profile[]
case "$SHELL" in
  */zsh) profile=~/.zshrc ;;
  *)     profile=~/.bashrc ;;
esac
line='export PATH="$HOME/.local/bin:$PATH"'
touch "$profile"
grep -qxF "$line" "$profile" || echo "$line" >> "$profile"
# end::profile[]

# tag::first-run[]
frg run -- echo hello
# end::first-run[]

# tag::first-failure[]
frg run -- grep tea no-such-file
# end::first-failure[]

# tag::first-search[]
mkdir -p ~/forge-first
cd ~/forge-first
echo "Buy tea and a cup" > list.txt
frg --pretty grep tea .
# end::first-search[]

# tag::claude-add[]
claude mcp add forge -s user -- "$HOME/.local/bin/frg" --mcp
# end::claude-add[]

# tag::claude-check[]
cd ~
claude mcp get forge
# end::claude-check[]

# tag::codex-add[]
codex mcp add forge -- "$HOME/.local/bin/frg" --mcp
# end::codex-add[]

# tag::codex-check[]
codex mcp get forge
# end::codex-check[]

# tag::hooks-install[]
frg init --global
# end::hooks-install[]

# tag::hooks-show[]
frg init --global --show
# end::hooks-show[]
