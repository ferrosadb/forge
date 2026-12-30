#!/usr/bin/env bash
# The commands of operate.adoc, in page order. CI runs these regions.

# tag::path[]
export PATH="$HOME/.local/bin:$PATH"
# end::path[]

# tag::upgrade-download[]
cd ~/forge-download
archive=$(ls frg-*.tar.gz)
curl -fsSLO "https://github.com/ferrosadb/forge/releases/latest/download/$archive"
curl -fsSLO https://github.com/ferrosadb/forge/releases/latest/download/SHA256SUMS
if command -v sha256sum > /dev/null; then
  grep "$archive" SHA256SUMS | sha256sum -c -
else
  grep "$archive" SHA256SUMS | shasum -a 256 -c -
fi
# end::upgrade-download[]

# tag::upgrade-install[]
tar -xzf "$archive" -C ~/.local/bin ./frg
frg --version
# end::upgrade-install[]

# tag::unreachable[]
frg task list --cql-host 127.0.0.1:1
# end::unreachable[]

# tag::remove-hooks[]
frg init --global --uninstall
# end::remove-hooks[]

# tag::remove-claude[]
claude mcp remove forge -s user
# end::remove-claude[]

# tag::remove-codex[]
codex mcp remove forge
# end::remove-codex[]

# tag::remove-program[]
rm ~/.local/bin/frg
rm -r ~/forge-download
# end::remove-program[]

# tag::remove-data-macos[]
rm -rf ~/Library/"Application Support"/forge ~/Library/Caches/forge
# end::remove-data-macos[]

# tag::remove-data-linux[]
rm -rf ~/.local/share/forge ~/.cache/forge ~/.config/forge
# end::remove-data-linux[]

# tag::remove-settings[]
rm -rf ~/.config/forge.toml ~/.config/forge-board
# end::remove-settings[]
