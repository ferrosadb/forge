//! Listing a board larger than one read used to allow, against a real node.
//!
//! The list and the board stopped after 10,000 rows, which arrive in task id
//! order. On a board with more than that, an arbitrary part of the work was
//! missing from both, however important or recent it was.
//!
//! Needs a throwaway Ferrosa node, named by `FORGE_TEST_CQL_HOST`. There is no
//! default, so it cannot reach a real board by accident:
//!   FORGE_TEST_CQL_HOST=127.0.0.1:9042 \
//!     cargo test -p forge-tasks --test task_list_live -- --ignored

use forge_tasks::{TaskFilter, TaskStore};
use scylla::client::session::Session;
use scylla::client::session_builder::SessionBuilder;
use scylla::value::Row;

/// More than the 10,000 rows one read used to stop at.
const TRIAGE: usize = 10_500;
const BLOCKED: usize = 30;

fn host() -> String {
    std::env::var("FORGE_TEST_CQL_HOST").expect("FORGE_TEST_CQL_HOST names a throwaway node")
}

async fn session() -> Session {
    let session = SessionBuilder::new()
        .known_node(host())
        .user("ferrosa_admin", "ferrosa_admin")
        .build()
        .await
        .expect("connect to the throwaway node");
    session
        .query_unpaged(
            "CREATE KEYSPACE IF NOT EXISTS agent_memory WITH replication = \
             {'class': 'SimpleStrategy', 'replication_factor': 1}",
            (),
        )
        .await
        .expect("create keyspace");
    session
}

/// A board of its own: every test gets a fresh tenant.
fn seeded_board() -> TaskStore {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let tenant = uuid::Uuid::new_v4();
    let session = runtime.block_on(session());
    let store = TaskStore::connect(&[host()], Some(&tenant.to_string())).expect("open the board");
    runtime.block_on(async {
        let insert = session
            .prepare(
                "INSERT INTO agent_memory.tasks (tenant_id, task_id, title, body, status, \
                 assignee, priority, created_by, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, 'test', ?, ?)",
            )
            .await
            .expect("prepare");
        for n in 0..TRIAGE + BLOCKED {
            let status = if n < TRIAGE { "triage" } else { "blocked" };
            // The last triage task is the most important and has the last id,
            // so a read that stops early cannot see it.
            let priority = if n == TRIAGE - 1 { 99 } else { (n % 50) as i32 };
            let assignee = (n % 1_000 == 0).then_some("ada");
            let at = n as i64;
            let row = (
                tenant,
                format!("t_{n:08x}"),
                format!("Task {n}"),
                "a body nobody asked the list for",
                status,
                assignee,
                priority,
                at,
                at,
            );
            session
                .execute_unpaged(&insert, row)
                .await
                .expect("insert a task");
        }
    });
    store
}

fn filter(status: Option<&str>) -> TaskFilter {
    TaskFilter {
        status: status.map(str::to_owned),
        assignee: None,
        priority_gte: None,
        priority_lte: None,
        limit: Some(3),
    }
}

#[test]
#[ignore = "needs the throwaway node named by FORGE_TEST_CQL_HOST"]
fn a_board_of_any_size_is_listed_and_shown_whole() {
    let store = seeded_board();

    let page = store
        .list_tasks_paged(filter(Some("triage")), 0)
        .expect("list triage");
    assert_eq!(page.total, TRIAGE, "every matching task is counted");
    let shown: Vec<(&str, i32)> = page
        .tasks
        .iter()
        .map(|task| (task.task_id.as_str(), task.priority))
        .collect();
    assert_eq!(
        shown,
        vec![
            (format!("t_{:08x}", TRIAGE - 1).as_str(), 99),
            ("t_000028d1", 49),
            ("t_0000289f", 49),
        ],
        "most important first, then newest"
    );
    assert_eq!(
        page.tasks[0].body.as_deref(),
        Some("a body nobody asked the list for"),
        "the tasks on the page are whole"
    );

    let next = store
        .list_tasks_paged(filter(Some("triage")), 1)
        .expect("next page");
    assert_eq!(next.tasks[0].task_id, "t_000028d1", "an offset moves on");

    let mut by_ada = filter(None);
    by_ada.assignee = Some("ada".to_owned());
    let by_ada = store.list_tasks_paged(by_ada, 0).expect("list by assignee");
    assert_eq!(by_ada.total, 11);

    let mut urgent = filter(None);
    urgent.priority_gte = Some(50);
    let urgent = store.list_tasks_paged(urgent, 0).expect("list by priority");
    assert_eq!(urgent.total, 1);

    let columns = store.board().expect("board").columns;
    assert_eq!(columns.triage.len(), TRIAGE, "the board shows every task");
    assert_eq!(columns.blocked.len(), BLOCKED);
}

#[test]
#[ignore = "needs the throwaway node named by FORGE_TEST_CQL_HOST"]
fn opening_a_board_gives_it_the_index_the_list_reads() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let session = runtime.block_on(session());
    let _store = TaskStore::connect(&[host()], None).expect("open the board");
    let names: Vec<String> = runtime.block_on(async {
        let found = session
            .query_unpaged(
                "SELECT index_name FROM system_schema.indexes \
                 WHERE keyspace_name = 'agent_memory' AND table_name = 'tasks'",
                (),
            )
            .await
            .expect("read the indexes")
            .into_rows_result()
            .expect("rows");
        // Ferrosa returns every column of this table whatever was selected.
        let (at, _) = found
            .column_specs()
            .get_by_name("index_name")
            .expect("an index_name column");
        found
            .rows::<Row>()
            .expect("rows")
            .filter_map(|row| row.expect("row").columns[at].clone())
            .filter_map(|name| name.as_text().cloned())
            .collect()
    });
    assert!(
        names.iter().any(|name| name == "idx_tasks_status"),
        "found {names:?}"
    );
}
