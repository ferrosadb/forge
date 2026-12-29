# Watch several checkouts

A Git worktree is a second checkout of the same repository, often one for each
agent. Forge can show all of them and keep the code index of each one current.

Forge never deletes a checkout, a remote branch or a file. The commands here
work on the local repository and do not fetch.

## See what is there

`frg worktrees DIR` finds the repository that `DIR` belongs to and lists its
worktrees, with the files that were changed in each. A file that is changed in
two of them can become a conflict. `--live` keeps the list current until you
press Ctrl+C.

`--graph` adds the local branches and up to 80 recent commits. `--focus BRANCH`
tells you whether another local branch already contains that branch. "Merged"
means merged into the last `origin/main` that you fetched, or into the local
`main` when there is none.

## Keep the index current

`frg worktrees --watch --confirm` updates the index of the current checkout
after each change, until you press Ctrl+C. With `--all`, it does this for all
linked worktrees, also new ones. One checkout can have one watcher.

This sends the names of functions and files to the database in your settings,
also from work that is not committed yet.

## Read the statistics

| Command | What it shows |
|---|---|
| `frg code-stats` | Totals, the hardest Rust functions, and files with code smells |
| `frg code-stats --live` | The same, kept current |
| `frg code-stats --repository` | The index with the Git state: worktrees and how often files change |
| `frg code-stats --stream NAME` | Every row of one list, one JSON record on each line. If the index changes while you read, start again |

The numbers help you choose what to read. They are estimates: Forge counts by
name and does not run or type-check the code.

Coverage comes from `lcov.info` or `coverage/lcov.info`, which your test suite
writes. Without such a file, coverage is unknown and not zero.

## Remove a branch that is merged

`frg worktrees DIR --graph --prune-confirmed NAME TIP TARGET_REF TARGET_OID`
deletes one local branch. `TIP` is the commit you saw in the graph, and
`TARGET_REF` with `TARGET_OID` is the branch that contains it. Forge checks both
again and refuses if something moved. It first saves the branch under a recovery
name. `git branch NAME RECOVERY-NAME` brings the branch back.
