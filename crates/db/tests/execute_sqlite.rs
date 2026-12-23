//! Executing SQL on a real SQLite database.

use querymoon_db::driver::{
    CellValues, ColumnKind, ConnectTarget, MAX_CELL_CHARS, MAX_MODIFYING_ROWS, Outcome, Page,
    ResultColumn, Session, TransactionState,
};
use std::time::Duration;

async fn session(dir: &tempfile::TempDir) -> Session {
    let path = dir.path().join("exec.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "create table items (id integer primary key, name text, price real, data blob,
                             meta json, created datetime);
         insert into items values (1, 'one', 1.5, x'0aff', '{\"a\":1}', '2026-01-02 03:04:05'),
                                  (2, null, 2.0, null, null, null);
         create table numbers (n integer);
         with recursive s(n) as (select 1 union all select n + 1 from s where n < 1200)
         insert into numbers select n from s;",
    )
    .unwrap();
    drop(conn);
    Session::connect(&ConnectTarget::Sqlite { path })
        .await
        .unwrap()
}

fn rows(outcome: Outcome) -> (Vec<ResultColumn>, Page) {
    match outcome {
        Outcome::Rows { columns, page } => (columns, page),
        Outcome::Done { .. } => panic!("expected rows, got {outcome:?}"),
    }
}

fn cells(row: &[Option<String>]) -> Vec<Option<&str>> {
    row.iter().map(Option::as_deref).collect()
}

#[tokio::test]
async fn selects_typed_columns() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let (columns, page) = rows(
        session
            .execute("select *, 40 + 2 as answer from items order by id", 100)
            .await
            .unwrap(),
    );
    let described: Vec<(&str, &str, ColumnKind)> = columns
        .iter()
        .map(|c| (c.name.as_str(), c.data_type.as_str(), c.kind))
        .collect();
    assert_eq!(
        described,
        [
            ("id", "integer", ColumnKind::Number),
            ("name", "text", ColumnKind::Text),
            ("price", "real", ColumnKind::Number),
            ("data", "blob", ColumnKind::Binary),
            ("meta", "json", ColumnKind::Json),
            ("created", "datetime", ColumnKind::Temporal),
            ("answer", "", ColumnKind::Number),
        ]
    );
    assert!(!page.more);
    assert_eq!(
        cells(&page.rows[0]),
        [
            Some("1"),
            Some("one"),
            Some("1.5"),
            Some("\\x0aff"),
            Some("{\"a\":1}"),
            Some("2026-01-02 03:04:05"),
            Some("42")
        ]
    );
    assert_eq!(
        cells(&page.rows[1]),
        [Some("2"), None, Some("2.0"), None, None, None, Some("42")]
    );
}

#[tokio::test]
async fn statements_without_results() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    assert_eq!(
        session.execute("create table t (x int)", 10).await.unwrap(),
        Outcome::Done {
            command: "CREATE".into(),
            rows_affected: None
        }
    );
    assert_eq!(
        session
            .execute("insert into t values (1), (2), (3)", 10)
            .await
            .unwrap(),
        Outcome::Done {
            command: "INSERT".into(),
            rows_affected: Some(3)
        }
    );
    assert_eq!(
        session
            .execute("update t set x = x + 1 where x > 1", 10)
            .await
            .unwrap(),
        Outcome::Done {
            command: "UPDATE".into(),
            rows_affected: Some(2)
        }
    );
}

#[tokio::test]
async fn pages_through_large_results() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let (columns, first) = rows(
        session
            .execute("select n from numbers order by n", 500)
            .await
            .unwrap(),
    );
    assert_eq!(columns[0].kind, ColumnKind::Number);
    assert_eq!(first.rows.len(), 500);
    assert!(first.more);
    assert_eq!(cells(&first.rows[499]), [Some("500")]);
    // Browsing metadata does not disturb the open result.
    let relations = session.relations("main").await.unwrap();
    assert!(
        relations.iter().any(|r| r.name == "numbers"),
        "{relations:?}"
    );
    let second = session.fetch(500).await.unwrap();
    assert_eq!(cells(&second.rows[0]), [Some("501")]);
    assert!(second.more);
    let third = session.fetch(500).await.unwrap();
    assert_eq!(third.rows.len(), 200);
    assert!(!third.more);
    assert_eq!(cells(&third.rows[199]), [Some("1200")]);
    let err = session.fetch(500).await.unwrap_err();
    assert!(err.0.contains("closed"), "{err}");
}

#[tokio::test]
async fn exact_page_boundary_has_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let (_, page) = rows(
        session
            .execute("select n from numbers where n <= 10", 10)
            .await
            .unwrap(),
    );
    assert_eq!(page.rows.len(), 10);
    assert!(!page.more);
}

#[tokio::test]
async fn running_a_statement_closes_the_open_result() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let (_, page) = rows(session.execute("select n from numbers", 10).await.unwrap());
    assert!(page.more);
    session.execute("select 1", 10).await.unwrap();
    let err = session.fetch(10).await.unwrap_err();
    assert!(err.0.contains("closed"), "{err}");
}

#[tokio::test]
async fn fetch_before_any_execution_fails() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    assert!(session.fetch(10).await.is_err());
}

#[tokio::test]
async fn syntax_errors_point_at_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let sql = "select * frm items";
    let err = session.execute(sql, 10).await.unwrap_err();
    assert!(err.message.contains("syntax error"), "{err}");
    assert_eq!(err.position, sql.find("frm"));
    let err = session
        .execute("select * from missing", 10)
        .await
        .unwrap_err();
    assert!(err.message.contains("no such table"), "{err}");
}

#[tokio::test]
async fn explicit_transactions_work() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    session.execute("begin", 10).await.unwrap();
    session.execute("delete from numbers", 10).await.unwrap();
    session.execute("rollback", 10).await.unwrap();
    let (_, page) = rows(
        session
            .execute("select count(*) from numbers", 10)
            .await
            .unwrap(),
    );
    assert_eq!(cells(&page.rows[0]), [Some("1200")]);
}

#[tokio::test]
async fn transaction_state_comes_from_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let state = || async { session.transaction_state().await.unwrap() };
    assert_eq!(state().await, TransactionState::Idle, "nothing ran yet");
    session.commit().await.unwrap();
    session.rollback().await.unwrap();
    assert_eq!(state().await, TransactionState::Idle);

    session.begin().await.unwrap();
    assert_eq!(state().await, TransactionState::Active);
    session.execute("delete from numbers", 10).await.unwrap();
    session.rollback().await.unwrap();
    assert_eq!(state().await, TransactionState::Idle);

    // Opened by the SQL; an open result keeps its state and commit closes it.
    session.execute("begin", 10).await.unwrap();
    session
        .execute("delete from numbers where n > 1000", 10)
        .await
        .unwrap();
    let (_, page) = rows(session.execute("select n from numbers", 10).await.unwrap());
    assert!(page.more);
    assert_eq!(state().await, TransactionState::Active);
    assert_eq!(
        session.fetch(10).await.unwrap().rows.len(),
        10,
        "still open"
    );
    session.commit().await.unwrap();
    assert_eq!(state().await, TransactionState::Idle);
    assert!(session.fetch(10).await.is_err(), "closed by the commit");
    let (_, page) = rows(
        session
            .execute("select count(*) from numbers", 10)
            .await
            .unwrap(),
    );
    assert_eq!(cells(&page.rows[0]), [Some("1000")]);
}

#[tokio::test]
async fn cancels_a_running_statement() {
    let dir = tempfile::tempdir().unwrap();
    let session = std::sync::Arc::new(session(&dir).await);
    // Nothing executed yet: cancelling is a no-op.
    session.canceller().cancel().await;
    session.execute("select 1", 1).await.unwrap();
    let canceller = session.canceller();
    let running = {
        let session = std::sync::Arc::clone(&session);
        tokio::spawn(async move {
            session
                .execute(
                    "with recursive s(n) as (select 1 union all select n + 1 from s) \
                     select count(*) from s",
                    10,
                )
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    canceller.cancel().await;
    let err = tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("cancelled in time")
        .unwrap()
        .unwrap_err();
    assert!(err.message.contains("interrupt"), "{err}");
    // The session is usable afterwards.
    let (_, page) = rows(session.execute("select 7", 1).await.unwrap());
    assert_eq!(cells(&page.rows[0]), [Some("7")]);
}

#[tokio::test]
async fn dialect_is_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    assert_eq!(session.dialect(), querymoon_db::split::Dialect::Sqlite);
    session.close().await;
}

#[tokio::test]
async fn closing_the_open_result_frees_the_table() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    session.close_result().await; // Nothing executed yet: no-op.
    let (_, page) = rows(session.execute("select n from numbers", 10).await.unwrap());
    assert!(page.more);
    session.close_result().await;
    let err = session.fetch(10).await.unwrap_err();
    assert!(err.0.contains("closed"), "{err}");
    // With the reading statement gone, another connection can write.
    let other = rusqlite::Connection::open(dir.path().join("exec.db")).unwrap();
    other.execute("delete from numbers", []).unwrap();
    session.close_result().await; // Again: no-op.
}

#[tokio::test]
async fn long_values_are_clipped_for_the_grid_and_full_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let sql = "select printf('%.*c', 20000, 'x'), zeroblob(8000)";
    let (_, page) = rows(session.execute(sql, 10).await.unwrap());
    let text = page.rows[0][0].as_deref().unwrap();
    assert_eq!(text.chars().count(), MAX_CELL_CHARS + 1);
    assert!(text.ends_with('…'));
    assert!(page.rows[0][1].as_deref().unwrap().ends_with('…'));

    let (_, page) = rows(
        session
            .execute_with(sql, 10, CellValues::Full)
            .await
            .unwrap(),
    );
    assert_eq!(
        page.rows[0][0].as_deref(),
        Some("x".repeat(20_000).as_str())
    );
    let full = format!("\\x{}", "00".repeat(8000));
    assert_eq!(page.rows[0][1].as_deref(), Some(full.as_str()));

    // Later pages follow the choice made at execution.
    let (_, first) = rows(
        session
            .execute_with(
                "select printf('%.*c', 12000, 'y') from numbers where n <= 3",
                1,
                CellValues::Full,
            )
            .await
            .unwrap(),
    );
    assert!(first.more);
    let next = session.fetch(5).await.unwrap();
    assert_eq!(next.rows.len(), 2);
    assert!(
        next.rows
            .iter()
            .all(|r| r[0].as_deref().unwrap().len() == 12_000)
    );
    session.close().await;
}

#[tokio::test]
async fn data_modifying_statements_run_to_completion() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let total = MAX_MODIFYING_ROWS + 5;
    let (_, page) = rows(
        session
            .execute(
                &format!(
                    "with recursive s(n) as (select 1 union all select n + 1 from s where n < {total})
                     insert into numbers select n from s returning n"
                ),
                10,
            )
            .await
            .unwrap(),
    );
    assert_eq!(page.rows.len(), MAX_MODIFYING_ROWS);
    assert!(!page.more);
    assert_eq!(page.rows_dropped, Some(5));
    assert!(session.fetch(10).await.is_err(), "no result stays open");
    // Committed and unlocked: another connection sees the rows and can write.
    let other = rusqlite::Connection::open(dir.path().join("exec.db")).unwrap();
    let count: i64 = other
        .query_row("select count(*) from numbers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1200 + i64::try_from(total).unwrap());
    other
        .execute("delete from numbers where rowid > 1200", [])
        .unwrap();

    // A small result keeps all its rows.
    let (_, page) = rows(
        session
            .execute("delete from numbers where n <= 20 returning n", 10)
            .await
            .unwrap(),
    );
    assert_eq!(page.rows.len(), 20);
    assert_eq!(page.rows_dropped, None);
    other
        .execute("delete from numbers where n = 21", [])
        .unwrap();
    session.close().await;
}

#[tokio::test]
async fn checks_statements_without_running_them() {
    use querymoon_db::driver::{Problem, Severity};
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    assert_eq!(session.check("select n from numbers").await.unwrap(), None);
    // Nothing runs: the delete is only compiled.
    assert_eq!(session.check("delete from numbers").await.unwrap(), None);
    let (_, page) = rows(
        session
            .execute("select count(*) from numbers", 1)
            .await
            .unwrap(),
    );
    assert_eq!(cells(&page.rows[0]), [Some("1200")]);

    let sql = "select * frm numbers";
    let Some(Problem {
        message,
        position,
        severity,
    }) = session.check(sql).await.unwrap()
    else {
        panic!("syntax error expected");
    };
    assert_eq!(severity, Severity::Error);
    assert!(message.contains("syntax error"), "{message}");
    assert_eq!(position, sql.find("frm"));

    let problem = session
        .check("select nope from numbers")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(problem.severity, Severity::Warning);
    assert!(
        problem.message.contains("no such column"),
        "{}",
        problem.message
    );
    let problem = session
        .check("select * from missing")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(problem.severity, Severity::Warning);
    let problem = session.check("select (1").await.unwrap().unwrap();
    assert_eq!(problem.severity, Severity::Error, "{}", problem.message);
}

#[tokio::test]
async fn loads_the_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    session
        .execute(
            "create view cheap as select id, name from items where price < 2",
            1,
        )
        .await
        .unwrap();
    let catalog = session.catalog().await.unwrap();
    assert_eq!(catalog.search_path, ["main"]);
    let main = catalog.schema("main").unwrap();
    let names: Vec<&str> = main.relations.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["cheap", "items", "numbers"]);
    let (schema, items) = catalog.relation(None, "items").unwrap();
    assert_eq!(schema, "main");
    let id = &items.columns[0];
    assert_eq!(
        (id.name.as_str(), id.data_type.as_str(), id.primary_key),
        ("id", "integer", true)
    );
    assert_eq!(items.columns.len(), 6);
    assert_eq!(
        catalog.relation(None, "cheap").unwrap().1.kind,
        querymoon_db::driver::RelationKind::View
    );
    // Functions are listed where this SQLite build supports it.
    if !catalog.functions.is_empty() {
        assert!(catalog.functions.iter().any(|f| f.name == "lower"));
    }
}

#[tokio::test]
async fn columns_know_their_table_column() {
    use querymoon_db::driver::{ColumnOrigin, SourceColumn};
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    let (columns, _) = rows(
        session
            .execute(
                "select i.id, i.name as label, i.rowid, 1 + 1 as two, n.n \
                 from items i left join numbers n on n.n = i.id",
                10,
            )
            .await
            .unwrap(),
    );
    let named = |table: &str, column: &str| {
        Some(ColumnOrigin::Named {
            schema: "main".into(),
            table: table.into(),
            column: column.into(),
        })
    };
    let origins: Vec<_> = columns.iter().map(|c| c.origin.clone()).collect();
    assert_eq!(
        origins,
        [
            named("items", "id"),
            named("items", "name"),
            // `rowid` of a table with an INTEGER PRIMARY KEY is that column.
            named("items", "id"),
            None,
            named("numbers", "n"),
        ]
    );
    let (columns, _) = rows(
        session
            .execute("select rowid, n from numbers limit 1", 10)
            .await
            .unwrap(),
    );
    assert_eq!(columns[0].origin, named("numbers", "rowid"));
    // A compound select reports the origins of its first part only (rows of
    // the others are not from that table: editing refuses compounds).
    let (columns, _) = rows(
        session
            .execute("select id from items union all select n from numbers", 10)
            .await
            .unwrap(),
    );
    assert_eq!(columns[0].origin, named("items", "id"));
    // Subqueries keep the origin (sorting wraps the statement in one).
    let (columns, _) = rows(
        session
            .execute("select * from (select name from items) as s order by 1", 10)
            .await
            .unwrap(),
    );
    assert_eq!(columns[0].origin, named("items", "name"));
    let origins: Vec<_> = columns.iter().map(|c| c.origin.clone()).collect();
    assert_eq!(
        session.source_columns(&origins).await.unwrap(),
        [Some(SourceColumn {
            schema: "main".into(),
            table: "items".into(),
            column: "name".into(),
        })]
    );
}

#[tokio::test]
async fn updates_report_matched_rows() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir).await;
    assert_eq!(
        session
            .execute_update(
                "update items set name = name where id = 1",
                session.exec_generation()
            )
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        session
            .execute_update(
                "update items set name = 'x' where id = 9",
                session.exec_generation()
            )
            .await
            .unwrap(),
        0
    );
    let err = session
        .execute_update("select 1", session.exec_generation())
        .await
        .unwrap_err();
    assert_eq!(err.message, "not an UPDATE statement");
}

#[tokio::test]
async fn explain_join_and_lookup() {
    use querymoon_db::explain::{Mode, capture};
    for sql in [
        "select * from numbers join items on n=id",
        "select * from items where id=2",
        "select * from items where id in (select n from numbers)",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let p = capture(session(&dir).await, sql, Mode::Estimate)
            .await
            .unwrap();
        assert!(
            p.raw.contains("SEARCH") && p.nodes[0].cost.is_none(),
            "{p:?}"
        );
        if sql.contains(" in ") {
            assert!(p.nodes.iter().any(|n| n.parent.is_some()));
        }
    }
}

#[tokio::test]
async fn empty_sqlite_plans_are_valid() {
    use querymoon_db::explain::{Mode, capture};
    for sql in ["insert into numbers values (42)", "delete from numbers"] {
        let dir = tempfile::tempdir().unwrap();
        let plan = capture(session(&dir).await, sql, Mode::Estimate)
            .await
            .unwrap();
        assert!(plan.warning.is_none());
        assert_eq!(plan.nodes, []);
        assert_eq!(plan.raw, "[]");
    }
}
