# Forge

Forge is one program, `frg`, that helps coding agents and people get more out of
their tools. It runs builds and tests and returns a short result with the
failures, searches and outlines code, checks a change for problems, and keeps
checklists and a task board. You can use it from a terminal, and an agent such
as Claude Code or Codex can use the same functions as MCP tools.

[![CI](https://github.com/ferrosadb/forge/actions/workflows/ci.yml/badge.svg)](https://github.com/ferrosadb/forge/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

Forge is a developer preview. Command options and tool names can still change
before version 1.0.

## Install

These commands are for macOS on Apple silicon, and Linux on x86_64 or arm64.
Pick the archive for your computer and download it with its checksum:

<!-- step: getting-started#choose -->
```bash
mkdir -p ~/forge-download
cd ~/forge-download
case "$(uname -s) $(uname -m)" in
  "Darwin arm64")  archive=frg-macos-aarch64.tar.gz ;;
  "Linux x86_64")  archive=frg-linux-x86_64.tar.gz ;;
  "Linux aarch64") archive=frg-linux-aarch64.tar.gz ;;
  *) echo "There is no Forge archive for $(uname -s) $(uname -m)" >&2; false ;;
esac
```

<!-- step: getting-started#download -->
```bash
curl -fsSLO "https://github.com/ferrosadb/forge/releases/latest/download/$archive"
curl -fsSLO https://github.com/ferrosadb/forge/releases/latest/download/SHA256SUMS
```

Check the download. This must print the name of the archive and `OK`:

<!-- step: getting-started#verify -->
```bash
if command -v sha256sum > /dev/null; then
  grep "$archive" SHA256SUMS | sha256sum -c -
else
  grep "$archive" SHA256SUMS | shasum -a 256 -c -
fi
```

Put `frg` in `~/.local/bin`:

<!-- step: getting-started#unpack -->
```bash
mkdir -p ~/.local/bin
tar -xzf "$archive" -C ~/.local/bin ./frg
export PATH="$HOME/.local/bin:$PATH"
frg --version
```

Add the folder to your shell profile too, so that new terminals find `frg`:

<!-- step: getting-started#profile -->
```bash
case "$SHELL" in
  */zsh) profile=~/.zshrc ;;
  *)     profile=~/.bashrc ;;
esac
line='export PATH="$HOME/.local/bin:$PATH"'
touch "$profile"
grep -qxF "$line" "$profile" || echo "$line" >> "$profile"
```

With Homebrew, use `brew install ferrosadb/tap/forge` instead (macOS on Apple
silicon, or Linux). An archive for Windows is on the
[release page](https://github.com/ferrosadb/forge/releases/latest). To build
Forge yourself, see [CONTRIBUTING.md](CONTRIBUTING.md#install-from-source).

The package called `forge` on crates.io is a different project, so
`cargo install forge` does not install this program.

## Try it

`frg run` runs a command, shortens what it prints, and adds a status line:

<!-- step: getting-started#first-run -->
```bash
frg run -- echo hello
```

<!-- output: getting-started#first-run.txt -->
```text
hello
...
```

Put it in front of your test command to see the difference, for example
`frg run -- cargo test`.

## Connect an agent

For Claude Code:

<!-- step: getting-started#claude-add -->
```bash
claude mcp add forge -s user -- "$HOME/.local/bin/frg" --mcp
```

For Codex:

<!-- step: getting-started#codex-add -->
```bash
codex mcp add forge -- "$HOME/.local/bin/frg" --mcp
```

Restart the agent. Any other client that starts MCP servers over standard input
and output can run `frg` with the argument `--mcp`.

## Documentation

| Page | What it covers |
|---|---|
| [Install Forge and connect an agent](https://www.ferrosa.ai/productdocs/forge/getting-started.html) | The steps above in full, and the optional hooks for Claude Code |
| [Run, search and check code](https://www.ferrosa.ai/productdocs/forge/everyday-tools.html) | The everyday commands on a small project |
| [Checklists and the task board](https://www.ferrosa.ai/productdocs/forge/task-board.html) | Track work in a file, or in Ferrosa Database for all your projects and agents |
| [Index code and find callers](https://www.ferrosa.ai/productdocs/forge/code-index.html) | Who calls a function, and which files need care |
| [Commands, MCP tools, hooks and configuration](https://www.ferrosa.ai/productdocs/forge/reference.html) | Everything that is in `frg` |
| [Upgrade, remove and troubleshoot](https://www.ferrosa.ai/productdocs/forge/operate.html) | Also what Forge leaves on your computer: settings, backups and caches |
| [Fill the task board from a Google Sheet](docs/google-sheets.md) | Bugs that live in a spreadsheet |
| [Add documents to memory](docs/ingest-documents.md) | Web pages, papers and notes for Ferrosa Memory |
| [Watch several checkouts](docs/worktrees.md) | Git worktrees, live statistics and old branches |

The source of the first six pages is in [`docs/tutorials`](docs/tutorials). CI
runs the commands in them and compares the output. The commands in this file are
copies of the ones on those pages.

## The rest of the suite

Forge works alone. The task board and the code index need
[Ferrosa Database](https://github.com/ferrosadb/ferrosa).
[Ferrosa Memory](https://github.com/ferrosadb/ferrosa-memory) gives agents a
long-term memory in the same database, and finds the tasks on the board too.

## Help and contributing

Ask questions in the [Ferrosa Discord](https://discord.gg/BTpKMp9HRM) and report
problems in the [issue list](https://github.com/ferrosadb/forge/issues). To work
on Forge, read [CONTRIBUTING.md](CONTRIBUTING.md). Report a security problem as
[SECURITY.md](SECURITY.md) describes.

## License

Apache-2.0. See [LICENSE](LICENSE).
