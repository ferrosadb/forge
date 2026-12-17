//! Deleting a commented task on an old board and on a new one.
//!
//! Boards made before this test recorded the comment key without `task_id`,
//! because the table's ORDER BY did not name it. New boards have the full key.
//! On the first, a delete that does not name `comment_id` takes every comment
//! on the board; on the second, one that does not name `task_id` is refused.
//!
//! Alone in its file because it drops and recreates the comment table.
//!
//! Needs a throwaway Ferrosa node, named by `FORGE_TEST_CQL_HOST`. There is no
//! default, so it cannot reach a real board by accident:
//!   FORGE_TEST_CQL_HOST=127.0.0.1:9042 \
//!     cargo test -p forge-tasks --test comment_key_live -- --ignored

use forge_tasks::{CreateTaskRequest, TaskStore};
use scylla::client::session::Session;
use scylla::client::session_builder::SessionBuilder;
use scylla::value::Row;
use tokio::runtime::Runtime;

/// The comment table as forge first shipped it.
const OLD_COMMENTS: &str = "CREATE TABLE agent_memory.task_comments (tenant_id uuid, \
    task_id text, comment_id timeuuid, author text, body text, created_at bigint, \
    PRIMARY KEY (tenant_id, task_id, comment_id)) \
    WITH CLUSTERING ORDER BY (comment_id ASC)";

fn host() -> String {
    std::env::var("FORGE_TEST_CQL_HOST").expect("FORGE_TEST_CQL_HOST names a throwaway node")
}

fn rows(runtime: &Runtime, session: &Session, cql: &str) -> usize {
    let result = runtime
        .block_on(session.query_unpaged(cql, ()))
        .unwrap_or_else(|error| panic!("{cql}: {error}"));
    result
        .into_rows_result()
        .map_or(0, |found| found.rows::<Row>().expect("rows").count())
}

fn task_with_two_comments(store: &TaskStore, title: &str) -> String {
    let request: CreateTaskRequest =
        serde_json::from_value(serde_json::json!({ "title": title })).expect("a request");
    let task = store.create_task(request).expect("create a task");
    for body in ["first", "second"] {
        store
            .add_comment(&task.task_id, "test", body)
            .expect("comment");
    }
    task.task_id
}

fn delete_one_of_two(runtime: &Runtime, session: &Session, board: &str) {
    let tenant = uuid::Uuid::new_v4().to_string();
    let store = TaskStore::connect(&[host()], Some(&tenant)).expect("open the board");
    let goes = task_with_two_comments(&store, "goes");
    let stays = task_with_two_comments(&store, "stays");

    let outcome = store
        .delete_task(&goes, true)
        .unwrap_or_else(|error| panic!("{board}: {error:#}"));

    assert_eq!(outcome.comments_removed, 2, "{board}");
    let kept = store.find_task(&stays).expect("read").expect("still there");
    assert_eq!(
        kept.recent_comments.len(),
        2,
        "{board}: the other task's comments"
    );
    let left = format!("SELECT task_id FROM agent_memory.task_comments WHERE tenant_id = {tenant}");
    assert_eq!(rows(runtime, session, &left), 2, "{board}: comments left");
}

#[test]
#[ignore = "needs the throwaway node named by FORGE_TEST_CQL_HOST"]
fn deleting_a_task_keeps_the_comments_of_every_other_task() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let session = runtime
        .block_on(
            SessionBuilder::new()
                .known_node(host())
                .user("ferrosa_admin", "ferrosa_admin")
                .build(),
        )
        .expect("connect to the throwaway node");
    let run = |cql: &str| rows(&runtime, &session, cql);
    run(
        "CREATE KEYSPACE IF NOT EXISTS agent_memory WITH replication = \
         {'class': 'SimpleStrategy', 'replication_factor': 1}",
    );

    run("DROP TABLE IF EXISTS agent_memory.task_comments");
    run(OLD_COMMENTS);
    delete_one_of_two(&runtime, &session, "a board made by an older forge");

    // Opening the board creates the table this forge defines.
    run("DROP TABLE IF EXISTS agent_memory.task_comments");
    delete_one_of_two(&runtime, &session, "a new board");
    let key = run(
        "SELECT column_name FROM system_schema.columns WHERE keyspace_name = 'agent_memory' \
         AND table_name = 'task_comments' AND kind = 'clustering' ALLOW FILTERING",
    );
    assert_eq!(key, 2, "a new board's comment key names the task");
}
