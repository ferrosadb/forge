//! `TaskStore` — synchronous wrapper around the async scylla driver.
//!
//! Each `TaskStore` owns a single-thread tokio runtime and a scylla `Session`.
//! All public methods are synchronous; they drive the async session via
//! `rt.block_on(...)`.
//!
//! All CQL uses literal string interpolation (no PREPARE) to work around the
//! ferrosa PREPARE bug.  Single-quote characters in text values are escaped by
//! doubling them.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{Stream, StreamExt, TryStreamExt};
use scylla::client::session::Session;
use scylla::client::session_builder::SessionBuilder;
use scylla::response::query_result::QueryResult;
use scylla::statement::unprepared::Statement;
use scylla::value::{CqlValue, Row};
use serde::Serialize;
use uuid::Uuid;

use crate::schema::{
    added_column_name, classify_schema_failure, missing_board_tables, ALTER_TASKS_ADD_COLUMNS,
    BOARD_KEYSPACE, CREATE_STATUS_INDEX, CREATE_TASKS_TABLE, CREATE_TASK_COMMENTS_TABLE,
    CREATE_TASK_LINKS_TABLE, STATUS_INDEX,
};
use crate::types::{
    BoardRow, Comment, CreateTaskRequest, KanbanBoard, KanbanColumns, Task, TaskFilter, TaskOrigin,
    TaskStatus, TaskWithLinks, UpdateTaskPatch,
};

/// Fixed tenant UUID for the single-user forge setup.
const TENANT_ID: &str = "00000000-0000-0000-0000-000000000001";

/// Applied when a row's `priority` is NULL (a value the writer never stores, but
/// which an externally-inserted row may carry). Mirrors `create_task`'s default.
const DEFAULT_PRIORITY: i32 = 50;

/// Applied when a row's `created_by` is NULL. A label, not a decision input, so
/// a documented placeholder is better than failing an otherwise-readable board.
const DEFAULT_CREATED_BY: &str = "agent";

/// Escape a string for inline CQL (double any single quotes).
fn esc(s: &str) -> String {
    s.replace('\'', "''")
}

/// Format an optional string for CQL: NULL or 'value'.
fn opt_str(v: &Option<String>) -> String {
    match v {
        None => "null".to_string(),
        Some(s) => format!("'{}'", esc(s)),
    }
}

/// Timestamp in milliseconds since Unix epoch.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Generate a task ID: "t_" + 8 lowercase hex chars from a random UUID.
fn gen_task_id() -> String {
    let v = Uuid::new_v4().as_u128() as u32;
    format!("t_{:08x}", v)
}

/// Resolve a repository path to its primary checkout.
///
/// `git rev-parse --show-toplevel` reports the *linked worktree* when an
/// agent is running in one. Persisting that value makes the task board depend
/// on an ephemeral `.wt-*` directory. `git worktree list --porcelain` lists
/// the primary checkout first, which is the stable repository location used
/// to group and display work items.
///
/// This is deliberately best-effort: callers may legitimately use a path
/// that is not a Git checkout, and creating a task must not fail because Git
/// is unavailable.
fn primary_checkout(path: &str) -> String {
    let output = std::process::Command::new("git")
        .args(["-C", path, "worktree", "list", "--porcelain"])
        .output();
    let Ok(output) = output else {
        return path.to_owned();
    };
    if !output.status.success() {
        return path.to_owned();
    }
    let worktrees = String::from_utf8_lossy(&output.stdout);
    let root = primary_checkout_from_worktree_list(&worktrees);
    root.and_then(|root| std::fs::canonicalize(root).ok())
        .map(|root| root.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.unwrap_or(path).to_owned())
}

fn primary_checkout_from_worktree_list(worktrees: &str) -> Option<&str> {
    worktrees
        .lines()
        .find_map(|line| line.strip_prefix("worktree "))
}

/// Store repository work against its stable primary checkout, never the
/// transient linked worktree an agent happened to use.
fn normalized_workspace_path(kind: Option<&str>, path: Option<&str>) -> Option<String> {
    match (kind, path) {
        (Some("repo"), Some(path)) if !path.is_empty() => Some(primary_checkout(path)),
        (_, Some(path)) => Some(path.to_owned()),
        (_, None) => None,
    }
}

// ---------------------------------------------------------------------------
// Helper: run a CQL statement on an Arc<Session> in a blocking fashion.
// ---------------------------------------------------------------------------

macro_rules! cql_exec {
    ($rt:expr, $session:expr, $cql:expr) => {{
        let session = Arc::clone($session);
        let cql: String = $cql;
        $rt.block_on(async move { session.query_unpaged(cql.as_str(), ()).await })
    }};
}

// ---------------------------------------------------------------------------
// TaskStore
// ---------------------------------------------------------------------------

pub struct TaskStore {
    rt: tokio::runtime::Runtime,
    session: Arc<Session>,
    tenant_id: String,
}

/// Every column [`parse_task_row`] reads, in its order.
const TASK_COLUMNS: &str = "task_id, title, body, status, assignee, reviewer, priority, \
     workspace_kind, workspace_path, created_by, origin, block_reason, result, summary, \
     metadata, skills, related_entity_ids, created_at, updated_at";

/// Rows the server sends at a time. A read of any size finishes; this bounds
/// what is held at once.
///
/// Larger than the driver's 5,000 because Ferrosa v0.41.10 starts each page by
/// reading from the beginning again, so more pages cost more than more rows.
const ROWS_PER_PAGE: i32 = 20_000;

/// Newest first, with task_id breaking ties so the order is total and a page
/// boundary cannot shuffle between reads.
pub(crate) fn sort_newest_first(tasks: &mut [Task]) {
    tasks.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.task_id.cmp(&b.task_id))
    });
}

/// One page of a list.
#[derive(Debug, Clone)]
pub struct FetchedTasks {
    pub tasks: Vec<Task>,
    /// Every task that matched, on this page or not.
    pub total: usize,
}

/// Where a task belongs in a list, most important first: priority, then
/// newest, then task id.
///
/// The task id makes the order total. Paging splits one order across several
/// reads, so a pair left in an unspecified order could swap between calls, and
/// a task that swaps across a page boundary is shown twice or never.
type Place = (Reverse<i32>, Reverse<i64>, String);

/// The first `keep` tasks among any number offered, in order.
///
/// Rows arrive in task id order, so the most important can be the last one
/// read. Every match is looked at, and only the tasks still in the running are
/// held.
struct Shortlist {
    keep: usize,
    best: BTreeMap<Place, Task>,
    offered: usize,
}

impl Shortlist {
    fn new(keep: usize) -> Self {
        Self {
            keep,
            best: BTreeMap::new(),
            offered: 0,
        }
    }

    fn offer(&mut self, task: Task) {
        self.offered += 1;
        let place = (
            Reverse(task.priority),
            Reverse(task.created_at),
            task.task_id.clone(),
        );
        self.best.insert(place, task);
        if self.best.len() > self.keep {
            self.best.pop_last();
        }
    }

    /// The tasks in order, from `offset` on.
    fn page_from(self, offset: usize) -> Vec<Task> {
        self.best.into_values().skip(offset).collect()
    }
}

/// The statement that reads a list's tasks.
///
/// A status is looked up in its index. [`passes`] compares the rest: Ferrosa's
/// indexes answer "=" only, and there is none on assignee.
fn list_query(tenant_id: &str, status: Option<&str>) -> String {
    let status = status.map_or(String::new(), |s| format!(" AND status='{}'", esc(s)));
    format!("SELECT {TASK_COLUMNS} FROM agent_memory.tasks WHERE tenant_id={tenant_id}{status}")
}

/// Whether a task has the assignee and priority a list asked for.
fn passes(filter: &TaskFilter, task: &Task) -> bool {
    filter
        .priority_gte
        .is_none_or(|least| task.priority >= least)
        && filter.priority_lte.is_none_or(|most| task.priority <= most)
        && (filter.assignee.is_none() || filter.assignee == task.assignee)
}

/// Hand every row to `visit` as it arrives.
///
/// One row that cannot be read fails the whole read. Leaving it out would
/// report a board with fewer tasks and no error, and the caller could not tell
/// "this task does not exist" from "I could not decode it".
async fn visit_rows(
    rows: impl Stream<Item = Result<Row>>,
    mut visit: impl FnMut(Row) -> Result<()>,
) -> Result<()> {
    let mut rows = std::pin::pin!(rows.enumerate());
    while let Some((i, row)) = rows.next().await {
        row.and_then(&mut visit)
            .with_context(|| format!("row {i}"))?;
    }
    Ok(())
}

/// How many rows a single board column may return before it is cut.
///
/// `task_board` had no per-column bound at all: it returned every row the
/// fetch bound allowed, slimmed. Measured against a live board that is
/// 9,624 rows at ~535 bytes each = 5.1 MB of JSON, or 6.5 MB with the prose
/// fields — for a call whose whole purpose is "what is in flight". An agent
/// cannot read 5 MB, and a client that caps its tool output instead gets a
/// board truncated mid-JSON (unparseable) rather than a usable window.
///
/// Two caps, because the columns do not cost the same. The *open* columns are
/// what a caller decides from and are small in practice (the live board holds
/// 26 ready, 23 in_progress, 30 blocked), so a high cap costs almost nothing
/// and never cuts real work. `triage` and `complete` are a backlog and a
/// history: together they were 9,545 of the 9,624 rows. Ordering is newest
/// first, so a small cap on those shows the most recent and says what it hid.
pub const BOARD_COLUMN_LIMIT: usize = 200;

/// Cap for the backlog and history columns (`triage`, `complete`).
///
/// 25 newest is enough to see what was just captured or just finished; the
/// rest is a page away through `task_list` with a status filter.
pub const BOARD_BACKLOG_LIMIT: usize = 25;

/// A board column that may have been cut, and says so.
///
/// Mirrors `FetchedTasks`: a capped read that reports itself is usable, one
/// that silently returns a window is worse than an error. `total` is the count
/// that matched before the cap, so a caller can see the window is a window.
#[derive(Debug, Clone, Serialize)]
pub struct BoardColumn {
    pub rows: Vec<BoardRow>,
    /// Rows that matched in this column before the cap was applied.
    pub total: usize,
    /// True when `rows.len() < total`, i.e. the column was cut.
    pub truncated: bool,
}

impl BoardColumn {
    /// Cut a column to `limit`, reporting how many matched before the cut.
    fn capped(mut rows: Vec<BoardRow>, limit: usize) -> BoardColumn {
        let total = rows.len();
        rows.truncate(limit);
        BoardColumn {
            rows,
            total,
            truncated: total > limit,
        }
    }
}

/// A board read, with each column carrying its own window.
///
/// Same shape as `KanbanColumns` but reporting per column: a board can be
/// mostly complete while one column is cut, and a single top-level flag would
/// hide which one. `columns_total` is the whole-board count before any cap.
#[derive(Debug, Clone, Serialize)]
pub struct CappedBoard {
    pub columns: CappedColumns,
    /// Rows across every column before the per-column cap.
    pub columns_total: usize,
    /// True when any column was cut.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CappedColumns {
    pub draft: BoardColumn,
    pub triage: BoardColumn,
    pub ready: BoardColumn,
    pub in_progress: BoardColumn,
    pub blocked: BoardColumn,
    pub complete: BoardColumn,
}

impl CappedBoard {
    /// A one-line hint naming the columns that were cut, or None when complete.
    ///
    /// Same reasoning as [`page_hint`]: a truncated answer that reads as a
    /// complete one is the failure this board already hit.
    pub fn hint(&self) -> Option<String> {
        let mut cut: Vec<String> = Vec::new();
        for (name, col) in [
            ("draft", &self.columns.draft),
            ("triage", &self.columns.triage),
            ("ready", &self.columns.ready),
            ("in_progress", &self.columns.in_progress),
            ("blocked", &self.columns.blocked),
            ("complete", &self.columns.complete),
        ] {
            if col.truncated {
                cut.push(format!(
                    "{name} (showing {} of {})",
                    col.rows.len(),
                    col.total
                ));
            }
        }
        if cut.is_empty() {
            return None;
        }
        Some(format!(
            "Column caps applied: {}. Newest first; use task_list with a status filter to page a column.",
            cut.join(", ")
        ))
    }
}

impl TaskStore {
    /// Connect to the CQL cluster, create schema, and return a `TaskStore`.
    ///
    /// `cql_hosts` are the bootstrap contact points: passing every node lets the
    /// driver start from whichever is up and fail over for queries, so the board
    /// survives a single node loss instead of dying with one fixed contact point.
    ///
    /// The credential resolves through the usual layers (see the `config`
    /// module); the hosts are taken as given.
    pub fn connect(cql_hosts: &[String], tenant_id: Option<&str>) -> Result<Self> {
        anyhow::ensure!(
            !cql_hosts.is_empty(),
            "no CQL contact point configured for the task board -- set --cql-host, \
             FORGE_CQL_HOST, or cql_host in .forge/config.toml / ~/.config/forge.toml"
        );
        let target = crate::config::resolve_board_target_for_hosts(cql_hosts)?;
        Self::connect_to(&target, tenant_id)
    }

    /// Resolve the board's hosts and credential from the flag/argument
    /// (`explicit_host`), the environment and the config files, and connect.
    /// This is what every CLI command and MCP tool uses: unlike [`Self::connect`]
    /// it knows which layer supplied the host, so a failure can name it.
    pub fn open(explicit_host: Option<&str>, tenant_id: Option<&str>) -> Result<Self> {
        let target = crate::config::resolve_board_target(explicit_host)?;
        Self::connect_to(&target, tenant_id)
    }

    /// Connect to a fully resolved board target.
    pub fn connect_to(
        target: &crate::config::BoardTarget,
        tenant_id: Option<&str>,
    ) -> Result<Self> {
        let store = Self::connect_raw(target, tenant_id)?;
        let contacted = target.hosts.join(", ");
        let provenance = target.describe();
        // Report the cause the cluster actually gave. The previous wording told
        // every failure that the keyspace was not usable and to create it --
        // advice that is wrong for a timeout, wrong for a permission problem,
        // and points at a keyspace holding thousands of live rows.
        store.ensure_schema().map_err(|error| {
            let failure = classify_schema_failure(&format!("{error:#}"));
            error.context(format!(
                "connected to {contacted}, but could not verify the task board schema in \
                 '{BOARD_KEYSPACE}' -- {} ({provenance})",
                failure.advice()
            ))
        })?;
        Ok(store)
    }

    /// The driver's live view of the board cluster, derived from the topology it
    /// discovered via `system.peers` (the advertised client addresses, so this is
    /// NAT/Docker-correct): how many nodes are known and how many are up.
    /// A node counts as up when the driver holds an open connection to it
    /// (`Node::is_connected()`) — the same pools it routes queries over, so it
    /// can't disagree with reality. Driver 1.x removed 0.15's `is_down()`, which
    /// followed the cluster's node up/down events instead.
    pub fn board_health(&self) -> crate::debug_stop::BoardHealth {
        let cluster = self.session.get_cluster_state();
        let nodes = cluster.get_nodes_info();
        let nodes_total = nodes.len();
        let nodes_up = nodes
            .iter()
            .filter(|n| n.is_enabled() && n.is_connected())
            .count();
        crate::debug_stop::BoardHealth {
            nodes_up,
            nodes_total,
        }
    }

    /// Create the three task tables if they don't exist (idempotent).
    /// Names of the board's tables that this keyspace already holds.
    ///
    /// A local read of `system_schema`, not a cluster-wide agreement. This is
    /// what lets the steady state issue no DDL at all.
    fn present_board_tables(&self) -> Result<Vec<String>> {
        let cql = format!(
            "SELECT table_name FROM system_schema.tables WHERE keyspace_name = '{BOARD_KEYSPACE}'"
        );
        let result = cql_exec!(self.rt, &self.session, cql)
            .context("ensure_schema: read system_schema.tables")?;
        let rows =
            select_rows(result).context("ensure_schema: expected system_schema.tables rows")?;
        let mut present = Vec::new();
        for row in rows {
            let name = col_str(row.columns.into_iter().next(), "column 0")
                .context("ensure_schema: parse system_schema.tables row")?;
            present.push(name);
        }
        Ok(present)
    }

    /// Whether the `tasks` table already carries `column`.
    fn tasks_column_exists(&self, column: &str) -> Result<bool> {
        let cql = format!(
            "SELECT column_name FROM system_schema.columns WHERE keyspace_name = \
             '{BOARD_KEYSPACE}' AND table_name = 'tasks'"
        );
        let result = cql_exec!(self.rt, &self.session, cql)
            .context("ensure_schema: read system_schema.columns")?;
        let rows =
            select_rows(result).context("ensure_schema: expected system_schema.columns rows")?;
        for row in rows {
            let name = col_str(row.columns.into_iter().next(), "column 0")
                .context("ensure_schema: parse system_schema.columns row")?;
            if name == column {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Create only what is missing.
    ///
    /// This used to run three `CREATE TABLE IF NOT EXISTS` and every `ALTER` on
    /// EVERY connect, including a read-only `task list`. Schema DDL goes through
    /// cluster consensus, so one loaded or degraded cluster failed the entire
    /// board on statements whose answer was always "already exists" -- and the
    /// board is opened once per command. Reading `system_schema` first is local:
    /// an installed board issues no DDL, and a fresh one still gets its schema.
    fn ensure_schema(&self) -> Result<()> {
        let present = self.present_board_tables()?;
        for table in missing_board_tables(&present) {
            let stmt = match table {
                "tasks" => CREATE_TASKS_TABLE,
                "task_links" => CREATE_TASK_LINKS_TABLE,
                "task_comments" => CREATE_TASK_COMMENTS_TABLE,
                other => anyhow::bail!("ensure_schema: no CREATE statement for '{other}'"),
            };
            cql_exec!(self.rt, &self.session, stmt.to_string())
                .with_context(|| format!("ensure_schema: {}", first_line(stmt)))?;
        }

        // Columns added after the table shipped. CREATE IF NOT EXISTS will not
        // add them to an existing table, and every SELECT names its columns,
        // so without this the first read after an upgrade fails on a column
        // the deployed table does not have.
        //
        // Asked of system_schema rather than attempted-and-forgiven, for the
        // same reason as the tables above: the common answer is "it is already
        // there", and that answer should not cost a consensus round.
        for stmt in ALTER_TASKS_ADD_COLUMNS {
            let Some(column) = added_column_name(stmt) else {
                anyhow::bail!("ensure_schema: cannot read the column name out of '{stmt}'");
            };
            if self.tasks_column_exists(column)? {
                continue;
            }
            if let Err(error) = cql_exec!(self.rt, &self.session, stmt.to_string()) {
                // A concurrent connect may have added it between the read and
                // the write. Anything else is real: a column that silently
                // failed to appear takes the board down on the next read.
                let text = format!("{error:#}").to_lowercase();
                let already = text.contains("already exist")
                    || text.contains("conflicts with an existing column")
                    || text.contains("duplicate");
                if !already {
                    return Err(error)
                        .with_context(|| format!("ensure_schema: {}", first_line(stmt)));
                }
            }
        }
        // Lists are right without the index, only slower, so failing to add it
        // must not take the board away. It is tried again on the next connect.
        if let Err(error) = self.ensure_status_index() {
            eprintln!("warning: task lists will be slow, the status index is missing: {error:#}");
        }
        Ok(())
    }

    /// Add the status index to a board that lacks it.
    fn ensure_status_index(&self) -> Result<()> {
        let cql = format!(
            "SELECT index_name FROM system_schema.indexes WHERE keyspace_name = \
             '{BOARD_KEYSPACE}' AND table_name = 'tasks'"
        );
        let found = cql_exec!(self.rt, &self.session, cql)
            .context("read system_schema.indexes")?
            .into_rows_result()
            .context("the statement returned no rows result")?;
        // By name: Ferrosa returns every column of this table whatever was
        // selected.
        let (at, _) = found
            .column_specs()
            .get_by_name("index_name")
            .ok_or_else(|| anyhow!("system_schema.indexes has no index_name column"))?;
        for row in found.rows::<Row>().context("rows result metadata")? {
            let name = row.context("decode row")?.columns.into_iter().nth(at);
            if col_str(name, "index_name")? == STATUS_INDEX {
                return Ok(());
            }
        }
        cql_exec!(self.rt, &self.session, CREATE_STATUS_INDEX.to_string())
            .context(CREATE_STATUS_INDEX)?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Task CRUD
    // -----------------------------------------------------------------------

    /// Create a new task and return it.
    pub fn create_task(&self, req: CreateTaskRequest) -> Result<Task> {
        let task_id = gen_task_id();
        let now = now_ms();
        let status = TaskStatus::Triage;
        let priority = req.priority.unwrap_or(50);
        let created_by = req
            .created_by
            .clone()
            .unwrap_or_else(|| "agent".to_string());
        let workspace_path =
            normalized_workspace_path(req.workspace_kind.as_deref(), req.workspace_path.as_deref());

        let skills_set = format_set_text(req.skills.as_deref().unwrap_or(&[]));

        let cql = format!(
            "INSERT INTO agent_memory.tasks \
             (tenant_id, task_id, title, body, status, assignee, reviewer, priority, \
              workspace_kind, workspace_path, created_by, origin, block_reason, result, summary, \
              metadata, skills, related_entity_ids, created_at, updated_at) \
             VALUES ({tenant}, '{tid}', '{title}', {body}, '{status}', {assignee}, {reviewer}, \
              {priority}, {wkind}, {wpath}, '{cby}', '{origin}', null, null, null, {meta}, {skills}, \
              {{}}, {now}, {now})",
            tenant = self.tenant_id,
            tid = esc(&task_id),
            title = esc(&req.title),
            body = opt_str(&req.body),
            status = status.as_str(),
            assignee = opt_str(&req.assignee),
            reviewer = opt_str(&req.reviewer),
            priority = priority,
            wkind = opt_str(&req.workspace_kind),
            wpath = opt_str(&workspace_path),
            meta = opt_str(&req.metadata),
            cby = esc(&created_by),
            origin = req.origin.as_str(),
            skills = skills_set,
            now = now,
        );

        cql_exec!(self.rt, &self.session, cql).context("create_task INSERT")?;

        // Link to parents if provided
        if let Some(parents) = &req.parents {
            for parent_id in parents {
                self.link_tasks(parent_id, &task_id, "child")?;
            }
        }

        let task = Task {
            task_id,
            title: req.title,
            body: req.body,
            status,
            assignee: req.assignee,
            reviewer: req.reviewer,
            priority,
            workspace_kind: req.workspace_kind,
            workspace_path,
            created_by,
            origin: req.origin,
            block_reason: None,
            result: None,
            summary: None,
            metadata: req
                .metadata
                .map(|s| serde_json::from_str(&s).unwrap_or(serde_json::Value::String(s))),
            skills: req.skills.unwrap_or_default(),
            related_entity_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        Ok(task)
    }

    /// Apply a patch to an existing task and return the updated task.
    pub fn update_task(&self, task_id: &str, patch: UpdateTaskPatch) -> Result<Task> {
        let existing = self.get_task(task_id)?;
        let mut task = existing.task;
        let now = now_ms();

        if let Some(s) = patch.status {
            task.status = TaskStatus::parse(&s).ok_or_else(|| anyhow!("Unknown status: {}", s))?;
        }
        if let Some(a) = patch.assignee {
            task.assignee = Some(a);
        }
        if let Some(r) = patch.reviewer {
            task.reviewer = Some(r);
        }
        if let Some(p) = patch.priority {
            task.priority = p;
        }
        if let Some(t) = patch.title {
            task.title = t;
        }
        if let Some(b) = patch.body {
            task.body = Some(b);
        }
        if let Some(br) = patch.block_reason {
            task.block_reason = Some(br);
        }
        if let Some(res) = patch.result {
            task.result = Some(res);
        }
        if let Some(sum) = patch.summary {
            task.summary = Some(sum);
        }
        task.updated_at = now;

        let cql = format!(
            "UPDATE agent_memory.tasks SET \
             title={title}, body={body}, status='{status}', assignee={assignee}, \
             reviewer={reviewer}, priority={priority}, block_reason={block_reason}, \
             result={result}, summary={summary}, updated_at={now} \
             WHERE tenant_id={tenant} AND task_id='{tid}'",
            title = opt_str(&Some(task.title.clone())),
            body = opt_str(&task.body),
            status = task.status.as_str(),
            assignee = opt_str(&task.assignee),
            reviewer = opt_str(&task.reviewer),
            priority = task.priority,
            block_reason = opt_str(&task.block_reason),
            result = opt_str(&task.result),
            summary = opt_str(&task.summary),
            now = now,
            tenant = self.tenant_id,
            tid = esc(task_id),
        );

        cql_exec!(self.rt, &self.session, cql).context("update_task UPDATE")?;

        Ok(task)
    }

    /// Fetch a task with its links and recent comments. Errors when no such
    /// task exists; see [`TaskStore::find_task`] when absence is a legitimate
    /// answer rather than a failure.
    pub fn get_task(&self, task_id: &str) -> Result<TaskWithLinks> {
        self.find_task(task_id)?
            .ok_or_else(|| anyhow!("Task not found: {}", task_id))
    }

    /// Fetch a task, distinguishing "no such task" (`Ok(None)`) from "I could
    /// not read the board" (`Err`).
    ///
    /// `get_task(..).ok()` collapsed both into `None`, so a caller asking
    /// "does this task already exist?" during an outage was told "no" and acted
    /// on it -- creating a duplicate, or moving a finished task backwards
    /// because its protected status could not be read.
    pub fn find_task(&self, task_id: &str) -> Result<Option<TaskWithLinks>> {
        let Some(task) = self.fetch_task_row(task_id)? else {
            return Ok(None);
        };

        // Fetch links where this task is the source
        let links_cql = format!(
            "SELECT src_task_id, link_type, dst_task_id FROM agent_memory.task_links \
             WHERE tenant_id={tenant} AND src_task_id='{tid}'",
            tenant = self.tenant_id,
            tid = esc(task_id),
        );

        let links_result =
            cql_exec!(self.rt, &self.session, links_cql).context("get_task: fetch links")?;

        let mut parents = Vec::new();
        let mut children = Vec::new();
        let link_rows = select_rows(links_result).context("get_task: expected link rows")?;
        for row in link_rows {
            let mut cols = row.columns.into_iter();
            let _src = col_str(cols.next(), "task_links.src_task_id")?;
            let link_type = col_str(cols.next(), "task_links.link_type")?;
            let dst = col_str(cols.next(), "task_links.dst_task_id")?;
            if link_type == "parent" {
                parents.push(crate::types::TaskLink {
                    link_type: link_type.clone(),
                    task_id: dst,
                });
            } else {
                children.push(crate::types::TaskLink {
                    link_type: link_type.clone(),
                    task_id: dst,
                });
            }
        }

        // Recent comments (last 10 by timeuuid order)
        let comments_cql = format!(
            "SELECT author, body, created_at \
             FROM agent_memory.task_comments \
             WHERE tenant_id={tenant} AND task_id='{tid}' LIMIT 10",
            tenant = self.tenant_id,
            tid = esc(task_id),
        );

        let comments_result =
            cql_exec!(self.rt, &self.session, comments_cql).context("get_task: fetch comments")?;

        let mut recent_comments = Vec::new();
        let mut comment_seq: u32 = 0;
        let comment_rows =
            select_rows(comments_result).context("get_task: expected comment rows")?;
        for row in comment_rows {
            // A comment whose columns do not decode is schema drift, not an
            // empty comment: blanking the author and body used to publish a
            // row that says nothing and looks deliberate.
            let mut vals = row.columns.into_iter();
            let author = col_str(vals.next(), "task_comments.author")?;
            let body = col_str(vals.next(), "task_comments.body")?;
            let created_at = col_i64(vals.next(), "task_comments.created_at")?;
            comment_seq += 1;
            recent_comments.push(Comment {
                comment_id: format!("c{}", comment_seq),
                author,
                body,
                created_at,
            });
        }

        Ok(Some(TaskWithLinks {
            task,
            parents,
            children,
            recent_comments,
        }))
    }

    /// List tasks, most important first, optionally filtered by status, assignee
    /// and priority range.
    ///
    /// Every match is counted and considered; only the page is kept.
    pub fn list_tasks_paged(&self, filter: TaskFilter, offset: usize) -> Result<FetchedTasks> {
        let limit = filter.limit.unwrap_or_else(default_page_limit);
        let mut shortlist = Shortlist::new(offset.saturating_add(limit));
        let query = list_query(&self.tenant_id, filter.status.as_deref());
        self.rt
            .block_on(self.each_row(query, |row| {
                let task = parse_task_row(row)?;
                if passes(&filter, &task) {
                    shortlist.offer(task);
                }
                Ok(())
            }))
            .context("list tasks")?;
        Ok(FetchedTasks {
            total: shortlist.offered,
            tasks: shortlist.page_from(offset),
        })
    }

    /// Run a SELECT and hand over its rows as they arrive, however many.
    async fn each_row(&self, cql: String, visit: impl FnMut(Row) -> Result<()>) -> Result<()> {
        let query = Statement::new(cql).with_page_size(ROWS_PER_PAGE);
        let rows = self
            .session
            .query_iter(query, ())
            .await
            .context("SELECT")?
            .rows_stream::<Row>()
            .context("rows result metadata")?
            .map_err(|error| anyhow::Error::new(error).context("read the next row"));
        visit_rows(rows, visit).await
    }

    /// Create a parent→child link (stored in both directions).
    pub fn link_tasks(&self, parent_id: &str, child_id: &str, link_type: &str) -> Result<()> {
        let now = now_ms();

        // parent side: src=parent, link_type=child, dst=child
        let cql1 = format!(
            "INSERT INTO agent_memory.task_links \
             (tenant_id, src_task_id, link_type, dst_task_id, created_at) \
             VALUES ({tenant}, '{src}', '{lt}', '{dst}', {now})",
            tenant = self.tenant_id,
            src = esc(parent_id),
            lt = esc(link_type),
            dst = esc(child_id),
            now = now,
        );
        // child side: src=child, link_type=parent, dst=parent
        let cql2 = format!(
            "INSERT INTO agent_memory.task_links \
             (tenant_id, src_task_id, link_type, dst_task_id, created_at) \
             VALUES ({tenant}, '{src}', 'parent', '{dst}', {now})",
            tenant = self.tenant_id,
            src = esc(child_id),
            dst = esc(parent_id),
            now = now,
        );

        cql_exec!(self.rt, &self.session, cql1).context("link_tasks INSERT parent side")?;
        cql_exec!(self.rt, &self.session, cql2).context("link_tasks INSERT child side")?;
        Ok(())
    }

    /// Remove the link between two tasks (both directions).
    pub fn unlink_tasks(&self, parent_id: &str, child_id: &str) -> Result<()> {
        let cql1 = format!(
            "DELETE FROM agent_memory.task_links \
             WHERE tenant_id={tenant} AND src_task_id='{src}' AND link_type='child' \
             AND dst_task_id='{dst}'",
            tenant = self.tenant_id,
            src = esc(parent_id),
            dst = esc(child_id),
        );
        let cql2 = format!(
            "DELETE FROM agent_memory.task_links \
             WHERE tenant_id={tenant} AND src_task_id='{src}' AND link_type='parent' \
             AND dst_task_id='{dst}'",
            tenant = self.tenant_id,
            src = esc(child_id),
            dst = esc(parent_id),
        );

        cql_exec!(self.rt, &self.session, cql1).context("unlink_tasks DELETE parent side")?;
        cql_exec!(self.rt, &self.session, cql2).context("unlink_tasks DELETE child side")?;
        Ok(())
    }

    /// Delete a task.
    ///
    /// A task that is linked to another or carries comments is refused unless
    /// `force` is set, because deleting it silently would leave the other end
    /// of each link pointing at nothing. With `force`, both rows of every link
    /// (the parent's `child` row and the child's `parent` row) and every
    /// comment are deleted first, then the task. A task that does not exist is
    /// an error, never a quiet success: the caller may have the wrong board.
    pub fn delete_task(&self, task_id: &str, force: bool) -> Result<crate::DeleteOutcome> {
        let found = self
            .find_task(task_id)?
            .ok_or_else(|| anyhow!("Task not found: {task_id} (tenant {})", self.tenant_id))?;
        let comment_ids = self.comment_ids(task_id)?;
        let links = found.parents.len() + found.children.len();
        if (links > 0 || !comment_ids.is_empty()) && !force {
            bail!(
                "refusing to delete {task_id}: it has {links} link(s) and {} comment(s); \
                 pass --force to delete it together with them",
                comment_ids.len()
            );
        }
        for parent in &found.parents {
            self.unlink_tasks(&parent.task_id, task_id)?;
        }
        for child in &found.children {
            self.unlink_tasks(task_id, &child.task_id)?;
        }
        for comment_id in &comment_ids {
            let cql = format!(
                "DELETE FROM agent_memory.task_comments \
                 WHERE tenant_id={tenant} AND task_id='{tid}' AND comment_id={comment_id}",
                tenant = self.tenant_id,
                tid = esc(task_id),
            );
            cql_exec!(self.rt, &self.session, cql).context("delete_task: DELETE comment")?;
        }
        let cql = format!(
            "DELETE FROM agent_memory.tasks WHERE tenant_id={tenant} AND task_id='{tid}'",
            tenant = self.tenant_id,
            tid = esc(task_id),
        );
        cql_exec!(self.rt, &self.session, cql).context("delete_task: DELETE task")?;
        Ok(crate::DeleteOutcome {
            task_id: task_id.to_string(),
            links_removed: links,
            comments_removed: comment_ids.len(),
        })
    }

    /// Every comment id of `task_id` (not just the recent ten `find_task` shows).
    fn comment_ids(&self, task_id: &str) -> Result<Vec<uuid::Uuid>> {
        let cql = format!(
            "SELECT comment_id FROM agent_memory.task_comments \
             WHERE tenant_id={tenant} AND task_id='{tid}'",
            tenant = self.tenant_id,
            tid = esc(task_id),
        );
        let result =
            cql_exec!(self.rt, &self.session, cql).context("delete_task: fetch comment ids")?;
        let mut ids = Vec::new();
        for row in select_rows(result).context("delete_task: expected comment id rows")? {
            match row.columns.into_iter().next().flatten() {
                Some(CqlValue::Timeuuid(t)) => ids.push(uuid::Uuid::from(t)),
                Some(CqlValue::Uuid(u)) => ids.push(u),
                other => bail!("task_comments.comment_id has an unexpected value: {other:?}"),
            }
        }
        Ok(ids)
    }

    /// Add a comment to a task.
    pub fn add_comment(&self, task_id: &str, author: &str, body: &str) -> Result<Comment> {
        let now = now_ms();
        let cql = format!(
            "INSERT INTO agent_memory.task_comments \
             (tenant_id, task_id, comment_id, author, body, created_at) \
             VALUES ({tenant}, '{tid}', now(), '{author}', '{body}', {now})",
            tenant = self.tenant_id,
            tid = esc(task_id),
            author = esc(author),
            body = esc(body),
            now = now,
        );

        cql_exec!(self.rt, &self.session, cql).context("add_comment INSERT")?;

        Ok(Comment {
            comment_id: format!("ts:{}", now),
            author: author.to_string(),
            body: body.to_string(),
            created_at: now,
        })
    }

    /// Return all non-archived tasks grouped into a kanban board.
    pub fn board(&self) -> Result<KanbanBoard> {
        let query = list_query(&self.tenant_id, None);
        let mut draft = Vec::new();
        let mut triage = Vec::new();
        let mut ready = Vec::new();
        let mut in_progress = Vec::new();
        let mut blocked = Vec::new();
        let mut complete = Vec::new();

        self.rt
            .block_on(self.each_row(query, |row| {
                let task = parse_task_row(row)?;
                match task.status {
                    TaskStatus::Draft => draft.push(task),
                    TaskStatus::Triage => triage.push(task),
                    TaskStatus::Ready => ready.push(task),
                    TaskStatus::InProgress => in_progress.push(task),
                    TaskStatus::Blocked => blocked.push(task),
                    TaskStatus::Complete => complete.push(task),
                    TaskStatus::Archived => {}
                }
                Ok(())
            }))
            .context("read the board")?;

        // Newest first in every column. Without this the board's order was
        // task_id order -- arbitrary -- so the most recently captured work sat
        // wherever its id happened to fall.
        for column in [
            &mut draft,
            &mut triage,
            &mut ready,
            &mut in_progress,
            &mut blocked,
            &mut complete,
        ] {
            sort_newest_first(column);
        }

        Ok(KanbanBoard {
            columns: KanbanColumns {
                draft,
                triage,
                ready,
                in_progress,
                blocked,
                complete,
            },
        })
    }

    /// As `board`, with every column slimmed and cut to
    /// `BOARD_COLUMN_LIMIT`, reporting the window.
    ///
    /// This is what a caller who is *reading* the board wants: the plain
    /// `board()` returns every row the fetch bound allows, which on the live
    /// board is 9,624 rows and 5.1 MB of JSON. A caller that needs the
    /// whole thing (an export, a count) can still use `board()`.
    pub fn board_capped(&self, column_limit: usize) -> Result<CappedBoard> {
        let board = self.board()?;
        let cols = board.columns;
        let total = cols.draft.len()
            + cols.triage.len()
            + cols.ready.len()
            + cols.in_progress.len()
            + cols.blocked.len()
            + cols.complete.len();
        let cap = |rows: Vec<Task>, limit: usize| {
            BoardColumn::capped(rows.iter().map(Task::board_row).collect(), limit)
        };
        // `triage` and `complete` are a backlog and a history (9,545 of 9,624
        // rows on the live board); the open columns are what a caller actually
        // decides from and are small. Cap the two differently.
        let backlog_limit = column_limit.min(BOARD_BACKLOG_LIMIT);
        let capped = CappedColumns {
            draft: cap(cols.draft, column_limit),
            triage: cap(cols.triage, backlog_limit),
            ready: cap(cols.ready, column_limit),
            in_progress: cap(cols.in_progress, column_limit),
            blocked: cap(cols.blocked, column_limit),
            complete: cap(cols.complete, backlog_limit),
        };
        let truncated = capped.draft.truncated
            || capped.triage.truncated
            || capped.ready.truncated
            || capped.in_progress.truncated
            || capped.blocked.truncated
            || capped.complete.truncated;
        Ok(CappedBoard {
            columns: capped,
            columns_total: total,
            truncated,
        })
    }

    // -----------------------------------------------------------------------
    // Internals
    // -----------------------------------------------------------------------

    /// The task's own row, or `Ok(None)` when the board holds no such task.
    fn fetch_task_row(&self, task_id: &str) -> Result<Option<Task>> {
        let cql = format!(
            "SELECT {TASK_COLUMNS} FROM agent_memory.tasks \
             WHERE tenant_id={tenant} AND task_id='{tid}'",
            tenant = self.tenant_id,
            tid = esc(task_id),
        );

        let result = cql_exec!(self.rt, &self.session, cql).context("fetch_task_row SELECT")?;

        let rows = select_rows(result).context("fetch_task_row: expected rows")?;
        match rows.into_iter().next() {
            None => Ok(None),
            Some(row) => parse_task_row(row)
                .with_context(|| format!("task {task_id}"))
                .map(Some),
        }
    }
}

// ---------------------------------------------------------------------------
// Row parsing
// ---------------------------------------------------------------------------

/// Every row of a SELECT result, decoded column by column.
///
/// Fails when the statement returned no rows result or a row does not decode,
/// rather than reading as an empty table.
fn select_rows(result: QueryResult) -> Result<Vec<Row>> {
    let rows = result
        .into_rows_result()
        .context("the statement returned no rows result")?;
    rows.rows::<Row>()
        .context("rows result metadata")?
        .collect::<Result<Vec<Row>, _>>()
        .context("decode row")
}

/// Parse a CQL row into a `Task`.
///
/// Column order must match [`TASK_COLUMNS`].
///
/// Strict on purpose. A NULL in a nullable column is *data* and gets the
/// documented default; a column that is missing or of the wrong CQL type is
/// schema drift, and is an error rather than a plausible-looking task.
fn parse_task_row(row: Row) -> Result<Task> {
    let mut cols = row.columns.into_iter();

    let task_id = col_str(cols.next(), "task_id")?;
    let title = col_str(cols.next(), "title")?;
    let body = col_opt_str(cols.next());
    let status_str = col_str(cols.next(), "status")?;
    // An unrecognised status used to be silently filed under `triage`, which
    // put the task in the wrong kanban column and, for a `complete` task,
    // resurrected it as outstanding work.
    let status = TaskStatus::parse(&status_str).ok_or_else(|| {
        anyhow!(
            "task {task_id}: unknown status {status_str:?} -- the board schema is \
             ahead of this build of forge"
        )
    })?;
    let assignee = col_opt_str(cols.next());
    let reviewer = col_opt_str(cols.next());
    let priority = col_i32_or(cols.next(), "priority", DEFAULT_PRIORITY)?;
    let workspace_kind = col_opt_str(cols.next());
    let workspace_path = col_opt_str(cols.next());
    let created_by = col_opt_str_strict(cols.next(), "created_by")?
        .unwrap_or_else(|| DEFAULT_CREATED_BY.to_string());
    // Positionally after created_by, matching every SELECT above. A row
    // written before this column existed reads as NULL, which is Agent -- the
    // right answer for the 2,816 rows that were all filed by agents anyway.
    let origin = col_opt_str(cols.next())
        .and_then(|raw| TaskOrigin::parse(&raw))
        .unwrap_or_default();
    let block_reason = col_opt_str(cols.next());
    let result_val = col_opt_str(cols.next());
    let summary = col_opt_str(cols.next());
    let metadata = col_opt_str(cols.next())
        .map(|s| serde_json::from_str(&s).unwrap_or(serde_json::Value::String(s)));
    let _skills = cols.next(); // set<text> — skipped for now
    let _related = cols.next(); // set<uuid> — skipped for now
                                // Timestamps decide the newest-first order every read depends on. A row we
                                // cannot time would sort to the bottom and quietly fall out of any window.
    let created_at = col_i64(cols.next(), "created_at")?;
    let updated_at = col_i64(cols.next(), "updated_at")?;

    Ok(Task {
        task_id,
        title,
        body,
        status,
        assignee,
        reviewer,
        priority,
        workspace_kind,
        workspace_path,
        created_by,
        origin,
        block_reason,
        result: result_val,
        summary,
        metadata,
        skills: Vec::new(),
        related_entity_ids: Vec::new(),
        created_at,
        updated_at,
    })
}

fn col_str(v: Option<Option<CqlValue>>, name: &str) -> Result<String> {
    match v.flatten() {
        Some(CqlValue::Text(s)) => Ok(s),
        Some(CqlValue::Ascii(s)) => Ok(s),
        _ => Err(anyhow!("Missing or non-text column: {}", name)),
    }
}

fn col_opt_str(v: Option<Option<CqlValue>>) -> Option<String> {
    match v.flatten() {
        Some(CqlValue::Text(s)) => Some(s),
        Some(CqlValue::Ascii(s)) => Some(s),
        _ => None,
    }
}

/// `Ok(None)` for a CQL NULL, `Err` for a missing column or a non-text type.
/// [`col_opt_str`] cannot tell those apart, which is fine where the column is
/// genuinely optional and wrong where a decode failure would masquerade as one.
fn col_opt_str_strict(v: Option<Option<CqlValue>>, name: &str) -> Result<Option<String>> {
    match v {
        None => Err(anyhow!("Missing column: {}", name)),
        Some(None) => Ok(None),
        Some(Some(CqlValue::Text(s) | CqlValue::Ascii(s))) => Ok(Some(s)),
        Some(Some(other)) => Err(anyhow!(
            "Column {} is not text: {:?}",
            name,
            std::mem::discriminant(&other)
        )),
    }
}

/// A CQL `int`, defaulting when NULL but failing on a missing or mistyped column.
fn col_i32_or(v: Option<Option<CqlValue>>, name: &str, default: i32) -> Result<i32> {
    match v {
        None => Err(anyhow!("Missing column: {}", name)),
        Some(None) => Ok(default),
        Some(Some(CqlValue::Int(i))) => Ok(i),
        Some(Some(_)) => Err(anyhow!("Column {} is not an int", name)),
    }
}

/// A CQL `bigint`. Missing, NULL, or mistyped are all errors: every caller uses
/// these for ordering, and a fabricated 0 sorts the row out of sight.
fn col_i64(v: Option<Option<CqlValue>>, name: &str) -> Result<i64> {
    match v.flatten() {
        Some(CqlValue::BigInt(i)) => Ok(i),
        Some(_) => Err(anyhow!("Column {} is not a bigint", name)),
        None => Err(anyhow!("Missing or null column: {}", name)),
    }
}

/// First non-blank line of a CQL statement, for error context. Slicing the raw
/// first 50 bytes panics on a multi-byte boundary and reads as noise.
fn first_line(stmt: &str) -> &str {
    stmt.trim().lines().next().unwrap_or(stmt).trim()
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Format a slice of strings as a CQL set literal: {'a', 'b'}.
fn format_set_text(items: &[String]) -> String {
    if items.is_empty() {
        return "{}".to_string();
    }
    let inner: Vec<String> = items.iter().map(|s| format!("'{}'", esc(s))).collect();
    format!("{{{}}}", inner.join(", "))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Rows returned when the caller does not say how many they want.
///
/// Ten, not fifty. The common question is "what should I do next", and the
/// answer to that is a shortlist an agent can act on — fifty rows is mostly
/// tool-result tokens the caller will never read. Anyone who wants more can
/// ask for more, and `page_hint` tells them how.
pub const fn default_page_limit() -> usize {
    10
}

/// How to ask for the rest, when there is a rest.
///
/// Returns `None` for a complete answer so a finished result set does not
/// invite a pointless follow-up call.
///
/// This exists because a truncated answer that does not announce itself reads
/// as a complete one — the failure this board already hit once, when a LIMIT
/// silently dropped recent tasks and an agent could not see its own write.
pub fn page_hint(total: usize, offset: usize, returned: usize) -> Option<String> {
    let shown_through = offset.saturating_add(returned);
    if shown_through >= total || returned == 0 {
        return None;
    }
    Some(format!(
        "Showing {}-{} of {total}. {} more — call again with offset={shown_through} for the next page.",
        offset + 1,
        shown_through,
        total - shown_through,
    ))
}

impl TaskStore {
    fn connect_raw(target: &crate::config::BoardTarget, tenant_id: Option<&str>) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("build tokio runtime")?;

        let hosts = target.hosts.clone();
        // Every failure below names the contact points actually tried, AND which
        // configuration supplied them and the credential, and the role. Without
        // it the operator is told "Authentication failed - bad credentials" and
        // has no way to know WHICH host or WHOSE credential that was -- the flag,
        // the environment, the project config, the global config or the built-in
        // development default may each have supplied them (t_84fde1ee). The
        // description is in the OUTERMOST context because MCP tools report only
        // the top-level message.
        let contacted = hosts.join(", ");
        let provenance = target.describe();
        let credential = &target.credential;
        let session: Session = rt
            .block_on(async {
                SessionBuilder::new()
                    .known_nodes(&hosts)
                    .user(credential.username(), credential.password())
                    .build()
                    .await
            })
            .with_context(|| {
                format!(
                    "cannot reach the task board at {contacted} as role {} (CQL contact points \
                     tried) -- {provenance}",
                    credential.username()
                )
            })?;

        let session = Arc::new(session);
        let store = Self {
            rt,
            session,
            tenant_id: tenant_id.unwrap_or(TENANT_ID).to_string(),
        };
        Ok(store)
    }
}
mod code_index;
pub use code_index::CodeIndex;

#[cfg(test)]
mod tests {
    use super::*;
    use scylla::value::{CqlValue, Row};

    #[test]
    fn a_board_column_cap_reports_what_it_hid() {
        // A truncated answer that reads as a complete one is the failure this
        // board already hit once. A column must carry its own total.
        let rows: Vec<BoardRow> = (0..10)
            .map(|i| BoardRow {
                task_id: format!("t_{i}"),
                title: format!("task {i}"),
                status: crate::types::TaskStatus::Triage,
                priority: 50,
                assignee: None,
                workspace_path: None,
                block_reason: None,
                summary: None,
                created_at: i as i64,
                updated_at: i as i64,
            })
            .collect();
        let cut = BoardColumn::capped(rows.clone(), 3);
        assert_eq!(cut.rows.len(), 3);
        assert_eq!(cut.total, 10, "total must be pre-cap, not post-cap");
        assert!(cut.truncated);

        // A column that fits is not marked truncated.
        let whole = BoardColumn::capped(rows, 100);
        assert_eq!(whole.rows.len(), 10);
        assert_eq!(whole.total, 10);
        assert!(!whole.truncated);
    }

    #[test]
    fn the_board_caps_backlog_and_history_harder_than_the_open_columns() {
        // triage (8,652) and complete (893) were 9,545 of the 9,624 rows on the
        // live board; ready/in_progress/blocked were 79 in total. Capping them
        // the same spent the budget on history.
        //
        // Both facts are about constants, so they hold at compile time and a
        // future edit that inverts them fails the build rather than a test.
        const {
            assert!(BOARD_BACKLOG_LIMIT < BOARD_COLUMN_LIMIT);
            // The open columns on the live board must fit under the open cap,
            // or the cap would be cutting real work (30 blocked is the largest).
            assert!(BOARD_COLUMN_LIMIT >= 30);
        }
    }

    #[test]
    fn primary_checkout_is_the_first_worktree_git_reports() {
        assert_eq!(
            primary_checkout_from_worktree_list(
                "worktree /src/ferrosa-memory\nHEAD abc\n\nworktree /src/ferrosa-memory/.wt-task\nHEAD def\n"
            ),
            Some("/src/ferrosa-memory")
        );
    }

    #[test]
    fn non_repo_workspace_paths_are_left_unchanged() {
        assert_eq!(
            normalized_workspace_path(Some("directory"), Some("/tmp/.wt-not-a-repo")),
            Some("/tmp/.wt-not-a-repo".to_owned())
        );
    }

    /// A well-formed `tasks` row in the column order every SELECT uses.
    fn valid_row() -> Row {
        Row {
            columns: vec![
                Some(CqlValue::Text("t_00000001".into())), // task_id
                Some(CqlValue::Text("a title".into())),    // title
                Some(CqlValue::Text("a body".into())),     // body
                Some(CqlValue::Text("ready".into())),      // status
                None,                                      // assignee
                None,                                      // reviewer
                Some(CqlValue::Int(70)),                   // priority
                None,                                      // workspace_kind
                None,                                      // workspace_path
                Some(CqlValue::Text("agent".into())),      // created_by
                Some(CqlValue::Text("human".into())),      // origin
                None,                                      // block_reason
                None,                                      // result
                None,                                      // summary
                None,                                      // metadata
                None,                                      // skills
                None,                                      // related_entity_ids
                Some(CqlValue::BigInt(1_700_000_000_000)), // created_at
                Some(CqlValue::BigInt(1_700_000_000_001)), // updated_at
            ],
        }
    }

    fn row_with(index: usize, value: Option<CqlValue>) -> Row {
        let mut row = valid_row();
        row.columns[index] = value;
        row
    }

    /// Every task in `rows`, read the way the board reads them.
    fn read_all(rows: Vec<Row>) -> Result<Vec<Task>> {
        let mut tasks = Vec::new();
        let read = visit_rows(
            futures_util::stream::iter(rows.into_iter().map(Ok)),
            |row| {
                tasks.push(parse_task_row(row)?);
                Ok(())
            },
        );
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(read)?;
        Ok(tasks)
    }

    const STATUS: usize = 3;
    const PRIORITY: usize = 6;
    const CREATED_BY: usize = 9;
    const CREATED_AT: usize = 17;

    #[test]
    fn a_well_formed_row_parses() {
        let task = parse_task_row(valid_row()).expect("valid row");
        assert_eq!(task.task_id, "t_00000001");
        assert_eq!(task.status, TaskStatus::Ready);
        assert_eq!(task.priority, 70);
        assert_eq!(task.created_at, 1_700_000_000_000);
    }

    /// The board used to file an unrecognised status under `triage`. A task the
    /// cluster considers `complete` then reappeared as outstanding work, and a
    /// board written by a newer forge was silently mis-columned by an older one.
    #[test]
    fn an_unknown_status_is_an_error_not_a_task_filed_under_triage() {
        let err = parse_task_row(row_with(STATUS, Some(CqlValue::Text("in_review".into()))))
            .expect_err("an unknown status must not be guessed at");
        let rendered = format!("{err:#}");
        assert!(
            rendered.contains("in_review") && rendered.contains("t_00000001"),
            "the error should name the status and the task, got: {rendered}"
        );
    }

    #[test]
    fn a_mistyped_column_is_an_error_not_a_default_value() {
        // Schema drift, not data: `priority` is an int, and reading a text there
        // as 50 invents a value the board never stored.
        assert!(parse_task_row(row_with(PRIORITY, Some(CqlValue::Text("high".into())))).is_err());
        assert!(parse_task_row(row_with(CREATED_BY, Some(CqlValue::Int(1)))).is_err());
    }

    #[test]
    fn a_missing_timestamp_is_an_error_because_it_decides_the_read_order() {
        // created_at = 0 sorts to the bottom of every newest-first read, so a row
        // we cannot time silently drops out of any limited window.
        let err = parse_task_row(row_with(CREATED_AT, None))
            .expect_err("a row without a created_at must not be fabricated as epoch 0");
        assert!(format!("{err:#}").contains("created_at"));
    }

    #[test]
    fn a_short_row_is_an_error_not_a_partially_filled_task() {
        let mut row = valid_row();
        row.columns.truncate(4);
        assert!(parse_task_row(row).is_err());
    }

    #[test]
    fn a_null_in_a_nullable_column_keeps_its_documented_default() {
        // NULL is data, not a decode failure: the row is readable and the
        // documented default applies.
        let task = parse_task_row(row_with(PRIORITY, None)).expect("null priority is readable");
        assert_eq!(task.priority, DEFAULT_PRIORITY);
        let task = parse_task_row(row_with(CREATED_BY, None)).expect("null created_by is readable");
        assert_eq!(task.created_by, DEFAULT_CREATED_BY);
    }

    /// The board read used to be `if let Ok(task) = parse_task_row(row)`, so a
    /// row it could not decode simply did not appear. The caller got a shorter
    /// list and no error -- the same "I could not look" reported as "there is
    /// nothing", one task at a time.
    #[test]
    fn one_unreadable_row_fails_the_whole_read_instead_of_vanishing_from_it() {
        let rows = vec![
            valid_row(),
            row_with(STATUS, Some(CqlValue::Text("nonsense".into()))),
            valid_row(),
        ];
        let err = read_all(rows).expect_err("an undecodable row must fail the read");
        assert!(
            format!("{err:#}").contains("row 1"),
            "the error should say which row failed, got: {err:#}"
        );
    }

    #[test]
    fn all_readable_rows_are_returned() {
        let tasks = read_all(vec![valid_row(), valid_row()]).expect("both rows readable");
        assert_eq!(tasks.len(), 2);
    }

    #[test]
    fn first_line_of_a_statement_is_used_for_error_context() {
        // The old context sliced 50 raw bytes, which panics on a multi-byte
        // boundary and reads as truncated noise.
        assert_eq!(
            first_line(CREATE_TASKS_TABLE),
            "CREATE TABLE IF NOT EXISTS agent_memory.tasks ("
        );
    }

    /// A task with only the fields a list looks at.
    fn task_at(task_id: &str, priority: i32, created_at: i64) -> Task {
        let mut row = valid_row();
        row.columns[0] = Some(CqlValue::Text(task_id.into()));
        row.columns[PRIORITY] = Some(CqlValue::Int(priority));
        row.columns[CREATED_AT] = Some(CqlValue::BigInt(created_at));
        parse_task_row(row).expect("valid row")
    }

    /// The ids a list shows for these (id, priority, created_at) rows.
    fn listed(rows: &[(&str, i32, i64)], offset: usize, limit: usize) -> Vec<String> {
        let mut shortlist = Shortlist::new(offset + limit);
        for (task_id, priority, at) in rows {
            shortlist.offer(task_at(task_id, *priority, *at));
        }
        assert_eq!(shortlist.offered, rows.len(), "every match is counted");
        let page = shortlist.page_from(offset);
        page.into_iter().map(|task| task.task_id).collect()
    }

    /// "What should I do next" must answer by importance, not by recency: a P90
    /// blocker filed yesterday comes before a P30 note filed this morning.
    #[test]
    fn priority_order_puts_the_most_important_first() {
        let rows = [
            ("t_low_new", 30, 2_000),
            ("t_high_old", 90, 1_000),
            ("t_mid", 50, 1_500),
        ];
        assert_eq!(
            listed(&rows, 0, 10),
            vec!["t_high_old", "t_mid", "t_low_new"],
            "highest priority first, regardless of age"
        );
    }

    #[test]
    fn equal_priority_falls_back_to_newest_first() {
        let rows = [("t_older", 70, 1_000), ("t_newer", 70, 2_000)];
        assert_eq!(listed(&rows, 0, 10), vec!["t_newer", "t_older"]);
    }

    #[test]
    fn identical_priority_and_timestamp_still_have_a_stable_total_order() {
        let ordering = |ids: [&str; 3]| listed(&ids.map(|id| (id, 70, 1_000)), 0, 10);
        assert_eq!(
            ordering(["t_b", "t_a", "t_c"]),
            ordering(["t_c", "t_b", "t_a"]),
            "tie-breaking must not depend on input order"
        );
        assert_eq!(ordering(["t_b", "t_a", "t_c"]), vec!["t_a", "t_b", "t_c"]);
    }

    /// The most important task can be the last row read, and consecutive pages
    /// must add up to the whole order.
    #[test]
    fn pages_hold_the_best_of_every_row_and_join_up() {
        let names: Vec<String> = (0..100).map(|n| format!("t_{n:03}")).collect();
        let rows: Vec<(&str, i32, i64)> = names
            .iter()
            .zip(0..)
            .map(|(name, n)| (name.as_str(), (n * 37) % 11, i64::from(n % 7)))
            .collect();
        let whole = listed(&rows, 0, 100);
        assert_eq!(whole.len(), 100);
        let paged: Vec<String> = (0..10).flat_map(|p| listed(&rows, p * 10, 10)).collect();
        assert_eq!(paged, whole);
        assert_eq!(listed(&rows, 100, 10), Vec::<String>::new());
        assert_eq!(listed(&rows, 0, 0), Vec::<String>::new());
    }

    #[test]
    fn the_rest_of_the_filter_is_applied_to_each_row() {
        let task = |priority, assignee: Option<&str>| Task {
            assignee: assignee.map(str::to_owned),
            ..task_at("t_1", priority, 1)
        };
        let range = TaskFilter {
            priority_gte: Some(40),
            priority_lte: Some(60),
            ..TaskFilter::default()
        };
        assert!(passes(&range, &task(40, None)) && passes(&range, &task(60, None)));
        assert!(!passes(&range, &task(39, None)) && !passes(&range, &task(61, None)));
        let ada = TaskFilter {
            assignee: Some("ada".into()),
            ..TaskFilter::default()
        };
        assert!(passes(&ada, &task(1, Some("ada"))));
        assert!(!passes(&ada, &task(1, Some("bob"))) && !passes(&ada, &task(1, None)));
        assert!(passes(&TaskFilter::default(), &task(1, None)));
    }

    #[test]
    fn a_list_asks_for_a_status_without_a_cap_or_a_filtered_scan() {
        let query = list_query("tenant", Some("it's"));
        assert!(
            query.ends_with("FROM agent_memory.tasks WHERE tenant_id=tenant AND status='it''s'"),
            "{query}"
        );
        assert!(
            list_query("tenant", None).ends_with("WHERE tenant_id=tenant"),
            "a list without a status is the whole board"
        );
    }

    /// When more matched than were returned, the caller is TOLD, in terms it
    /// can act on directly. A truncated answer that does not announce itself
    /// reads as a complete one.
    #[test]
    fn a_partial_page_tells_the_caller_how_to_get_the_rest() {
        let hint = page_hint(47, 0, 10).expect("a partial page must hint");
        assert!(
            hint.contains("47"),
            "the hint must state the true total, got: {hint}"
        );
        assert!(
            hint.contains("offset=10"),
            "the hint must give the exact next offset, got: {hint}"
        );
    }

    /// Mid-way through the board the hint advances rather than repeating the
    /// first page.
    #[test]
    fn the_hint_advances_with_the_offset() {
        let hint = page_hint(47, 10, 10).expect("still more to come");
        assert!(
            hint.contains("offset=20"),
            "next offset must follow this page, got: {hint}"
        );
    }

    /// A complete answer must NOT invite a pointless follow-up call.
    #[test]
    fn a_complete_result_set_has_no_hint() {
        assert!(page_hint(10, 0, 10).is_none(), "exactly complete");
        assert!(page_hint(7, 0, 7).is_none(), "fewer than a full page");
        assert!(page_hint(47, 40, 7).is_none(), "final page");
        assert!(page_hint(0, 0, 0).is_none(), "empty board");
    }

    /// Asking for "the next things" should cost ten rows, not fifty.
    #[test]
    fn the_default_page_is_ten() {
        assert_eq!(default_page_limit(), 10);
    }
}
