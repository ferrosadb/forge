# Fill the task board from a Google Sheet

`frg sheet` connects a Google Sheet of bugs with the Forge task board. It adds
the open rows to the board and writes the state of the fix back to the sheet.
It changes only the columns that you allow. This is useful when a customer or a
test team keeps its bugs in a spreadsheet of its own.

You need a task board that works. See
[Track work with checklists and the task board](https://www.ferrosa.ai/productdocs/forge/task-board.html).

The commands on this page need a Google account, so they are not part of the
automatic test of the documentation.

## Describe the sheet

Copy the example
[`bug-tracker.toml`](../crates/sheet-sync/examples/bug-tracker.toml) to
`.forge/sheets/NAME.toml` in your project. `NAME` is a short name of your
choice; you use it in the commands. Then change these keys:

| Key | What it holds |
|---|---|
| `spreadsheet_id`, `tab` | The sheet. The id is the long part of its web address |
| `id_column` | The column with the number of each bug. It must be different in every row |
| `[columns]` | Which column of the sheet is which field of a task |
| `writable` | The only columns that Forge may change |
| `[status_map]` | Which state in the sheet is which status on the board |
| `dev_writable_status` | The states that Forge may set in the sheet |
| `terminal_status` | The states that end a bug. Forge does not import these rows or change their state |

Keep the lists above the `[columns]` and `[status_map]` parts, as in the
example. TOML requires this order.

Add `.forge/` to `.gitignore` if the id of the sheet should not be in your
repository.

## Give Forge access

Choose one of two ways.

### With your own Google account

1. In the [Google Cloud console](https://console.cloud.google.com/), enable the
   Google Sheets API and create an OAuth client of the type "Desktop app".
   Download its `client_secret.json`.
2. Tell Forge where the file is, with the variable
   `FORGE_GOOGLE_OAUTH_CLIENT` or with `client_secret_path` in the `[google]`
   part of `.forge/config.toml`.
3. Run `frg sheet auth NAME`. It opens a page in the browser where you give
   access. Forge asks only for access to spreadsheets.

Forge keeps the access token in a file that only you can read, in the
`sheet-sync` part of its settings folder: `~/Library/Application Support/forge`
on macOS and `~/.config/forge` on Linux.

### With a service account

A service account needs no browser, so it also works in CI.

1. Run
   [`provision-service-account.sh`](../crates/sheet-sync/examples/provision-service-account.sh).
   It needs the `gcloud` command, with you signed in. It creates the account and
   downloads its key.
2. Share the sheet with the email address that the script prints, as an editor.
3. Tell Forge where the key is, with the variable
   `FORGE_GOOGLE_SERVICE_ACCOUNT` or with `service_account_path` in the
   `[google]` part of `.forge/config.toml`.

You do not need `frg sheet auth` in this case.

## Bring bugs to the board

```sh
frg sheet pull NAME --dry-run
frg sheet pull NAME
```

The first command shows what would change and writes nothing. You can run
`pull` as often as you want: it finds the task of a row again and never moves a
task back to an earlier status. Forge remembers which task belongs to which row
in `.forge/sheets/NAME.state.toml`.

## Write a result back

```sh
frg sheet push NAME ROW-ID --status "In Progress" --fix-ver "1.4.2" --notes "Fixed the rounding" --dry-run
frg sheet push NAME ROW-ID --status "In Progress" --fix-ver "1.4.2" --notes "Fixed the rounding"
```

`ROW-ID` is the value in the id column.

* Forge writes only to the columns in `writable`, and checks that a second time
  just before it writes.
* It sets the state only to one of `dev_writable_status`. It leaves the state
  alone when the sheet has one that belongs to the owner of the sheet.
* If two rows have the same id, or two columns the same heading, it stops with
  an error and writes nothing.
