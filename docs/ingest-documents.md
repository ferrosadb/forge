# Add documents to memory

Forge can read a web page, a paper or notes, split it into its parts, and store
them in [Ferrosa Memory](https://github.com/ferrosadb/ferrosa-memory), where an
agent can find them later.

| Command | What it reads |
|---|---|
| `frg ingest-url URL` | A web page |
| `frg ingest-paper SOURCE` | A paper: an arXiv, DOI, Semantic Scholar, bioRxiv, medRxiv, PubMed, IEEE or ACM address, or a PDF file |
| `frg ingest-corpus PATH` | Markdown notes in Forge's corpus format |
| `frg ingest DIR --entities` | The documents and the code structure of a folder |

`frg ingest DIR` without `--entities` is for source code and does not need
Memory. See
[Index code and find callers](https://www.ferrosa.ai/productdocs/forge/code-index.html).

Our tests do not run the commands on this page.

## Look before you store

Add `--dry-run` to see what a command found. This needs neither Memory nor a
database:

```sh
frg --pretty ingest-url https://example.com --dry-run
```

`frg fetch-url URL` returns the text of a page and never stores anything. Use it
when an agent needs to read a page only once.

## Store in memory

Forge sends the parts to a Ferrosa Memory server that runs over HTTP, and that
has an embedding model. Tell Forge about it in `~/.config/ferrosa-memory.toml`:

```toml
[server]
transport = "http"
bind_addr = "127.0.0.1"
http_port = 8765
tenant_id = "the tenant id of your user on that server"
```

Put the user and password in the variables `FERROSA_MEMORY_HTTP_USER` and
`FERROSA_MEMORY_HTTP_PASS`.

Read the result. Parts that could not be stored are in `entities_failed` and
`edges_failed`, each with a reason. The command ends with exit code 0 also when
these lists are not empty.

Known problem: the option `--mcp-bin`, which starts a Memory server for one
command, ends with `CQL connection not yet established`. Forge sends the data
before that server has connected to the database.

## PDF files

A PDF needs the `pdftotext` command from Poppler: `brew install poppler` on
macOS, `sudo apt-get install poppler-utils` on Debian and Ubuntu.

Forge finds headings, paragraphs, tables, lists, captions and formulas, and puts
the text of pages with several columns in reading order. It leaves out running
headers, footers and watermarks. It reads the text that is in the file; it does
not recognize text in scanned pages, and it does not store pictures.

For a paper it stores the document, its authors, its sections and the main terms,
and how they belong together.

## What Forge does with web pages

Text from the web can try to give instructions to an agent. Forge removes
scripts, hidden text and known instruction patterns. It reads at most 5 MB of a
page, removes sensitive parts from addresses, and refuses addresses in your own
network.

`frg web-search` has no built-in search service. Set `FORGE_WEB_SEARCH_URL` to
the address of a SearXNG server that you trust.
