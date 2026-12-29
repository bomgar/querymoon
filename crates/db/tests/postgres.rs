//! Integration tests against a real PostgreSQL server, started in a container
//! (`querymoon-testdb`).

use querymoon_db::config::{PasswordSource, PostgresConfig, SslMode};
use querymoon_db::driver::{
    COMMIT_OUTCOME_UNKNOWN, CellValues, Column, ColumnKind, ConnectTarget, Constraint,
    ConstraintKind, Credentials, DdlObject, FAILED_TRANSACTION, ForeignKeyTarget, Index,
    LOST_TRANSACTION, MAX_CELL_CHARS, MAX_MODIFYING_ROWS, Outcome, Page, Relation, RelationKind,
    ResultColumn, Routine, RoutineKind, Sequence, Session, TransactionState, Trigger,
    test_connection,
};
use std::time::Duration;

fn target() -> Option<(PostgresConfig, Credentials)> {
    let server = querymoon_testdb::postgres()?;
    let config = PostgresConfig {
        host: server.host,
        port: server.port,
        database: "postgres".into(),
        user: server.user.into(),
        ssl_mode: SslMode::Prefer,
        password: PasswordSource::Keyring,
        default_schema: None,
    };
    Some((config, Some(server.password.to_owned()).into()))
}

macro_rules! require_postgres {
    () => {
        match target() {
            Some(t) => t,
            None => return,
        }
    };
}

#[tokio::test]
async fn reads_metadata() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_test_{}", std::process::id());
    let session = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!(
            "create table {schema}.users (id bigint primary key, name text not null, note varchar(20))"
        ),
        format!("create view {schema}.active as select id from {schema}.users"),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }

    assert!(
        session
            .server_version()
            .await
            .unwrap()
            .starts_with("PostgreSQL ")
    );
    let databases = session.databases().await.unwrap().unwrap();
    assert!(databases.iter().any(|d| d == "postgres"), "{databases:?}");
    assert!(!databases.iter().any(|d| d.starts_with("template")));
    let schemas = session.schemas().await.unwrap();
    assert!(schemas.contains(&schema), "{schemas:?}");
    assert!(
        !schemas
            .iter()
            .any(|s| s.starts_with("pg_") || s == "information_schema")
    );
    assert_eq!(
        session.relations(&schema).await.unwrap(),
        vec![
            Relation {
                name: "active".into(),
                kind: RelationKind::View,
                indexable: false,
                materialized: false,
            },
            Relation {
                name: "users".into(),
                kind: RelationKind::Table,
                indexable: true,
                materialized: false,
            },
        ]
    );
    assert_eq!(
        session.columns(&schema, "users").await.unwrap(),
        vec![
            Column {
                name: "id".into(),
                data_type: "bigint".into(),
                nullable: false,
                primary_key: true,
                foreign_key: false,
            },
            Column {
                name: "name".into(),
                data_type: "text".into(),
                nullable: false,
                primary_key: false,
                foreign_key: false,
            },
            Column {
                name: "note".into(),
                data_type: "character varying(20)".into(),
                nullable: true,
                primary_key: false,
                foreign_key: false,
            },
        ]
    );
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
    session.close().await;
}

#[tokio::test]
async fn reads_indexes() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_test_idx_{}", std::process::id());
    let session = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!(
            "create table {schema}.users (id bigint primary key, name text not null, note varchar(20))"
        ),
        format!("create view {schema}.active as select id from {schema}.users"),
        format!("create unique index users_lower_name on {schema}.users (lower(name), id)"),
        format!(
            "create index users_note_partial on {schema}.users using hash (note) where note is not null"
        ),
        format!("alter table {schema}.users add constraint users_name_key unique (name)"),
        format!("create materialized view {schema}.snapshot as select id from {schema}.users"),
        format!("create index snapshot_id on {schema}.snapshot (id)"),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }
    let snapshot = session
        .relations(&schema)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.name == "snapshot")
        .unwrap();
    assert_eq!(
        (snapshot.kind, snapshot.indexable, snapshot.materialized),
        (RelationKind::View, true, true)
    );
    let index = |name: &str, columns: &[&str]| Index {
        name: name.into(),
        columns: columns.iter().map(|c| (*c).to_owned()).collect(),
        unique: false,
        primary_key: false,
        constraint: false,
        method: Some("btree".into()),
        partial: false,
        predicate: None,
    };
    assert_eq!(
        session.indexes(&schema, "users").await.unwrap(),
        vec![
            Index {
                unique: true,
                primary_key: true,
                constraint: true,
                ..index("users_pkey", &["id"])
            },
            Index {
                unique: true,
                ..index("users_lower_name", &["lower(name)", "id"])
            },
            Index {
                unique: true,
                constraint: true,
                ..index("users_name_key", &["name"])
            },
            Index {
                method: Some("hash".into()),
                partial: true,
                predicate: Some("note IS NOT NULL".into()),
                ..index("users_note_partial", &["note"])
            },
        ]
    );
    assert_eq!(
        session.indexes(&schema, "snapshot").await.unwrap(),
        vec![index("snapshot_id", &["id"])]
    );
    assert_eq!(session.indexes(&schema, "active").await.unwrap(), vec![]);
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
    session.close().await;
}

#[tokio::test]
async fn reads_constraints() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_test_con_{}", std::process::id());
    let other = format!("{schema}_other");
    let session = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("drop schema if exists {other} cascade"),
        format!("create schema {schema}"),
        format!("create schema {other}"),
        format!("create table {other}.customers (id int primary key)"),
        format!("create table {schema}.products (sku text, region int, primary key (region, sku))"),
        format!(
            "create table {schema}.orders (id int primary key, \
             customer_id int not null references {other}.customers on delete cascade, \
             sku text, region int, price numeric check (price > 0), \
             code text constraint orders_code_key unique, \
             foreign key (region, sku) references {schema}.products on update set null)"
        ),
        format!("create view {schema}.v as select 1 as x"),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }
    let foreign: Vec<_> = session
        .columns(&schema, "orders")
        .await
        .unwrap()
        .into_iter()
        .filter(|c| c.foreign_key)
        .map(|c| c.name)
        .collect();
    assert_eq!(foreign, ["customer_id", "sku", "region"]);
    let strings = |v: &[&str]| v.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>();
    let constraint = |name: &str, kind, columns: &[&str]| Constraint {
        name: Some(name.into()),
        kind,
        columns: strings(columns),
        references: None,
        definition: None,
    };
    assert_eq!(
        session.constraints(&schema, "orders").await.unwrap(),
        vec![
            constraint("orders_pkey", ConstraintKind::PrimaryKey, &["id"]),
            Constraint {
                references: Some(ForeignKeyTarget {
                    schema: Some(other.clone()),
                    table: "customers".into(),
                    columns: strings(&["id"]),
                    on_delete: Some("cascade".into()),
                    on_update: None,
                }),
                ..constraint(
                    "orders_customer_id_fkey",
                    ConstraintKind::ForeignKey,
                    &["customer_id"]
                )
            },
            Constraint {
                references: Some(ForeignKeyTarget {
                    schema: None,
                    table: "products".into(),
                    columns: strings(&["region", "sku"]),
                    on_delete: None,
                    on_update: Some("set null".into()),
                }),
                ..constraint(
                    "orders_region_sku_fkey",
                    ConstraintKind::ForeignKey,
                    &["region", "sku"]
                )
            },
            constraint("orders_code_key", ConstraintKind::Unique, &["code"]),
            Constraint {
                definition: Some("(price > 0::numeric)".into()),
                ..constraint("orders_price_check", ConstraintKind::Check, &[])
            },
        ]
    );
    assert_eq!(session.constraints(&schema, "v").await.unwrap(), vec![]);
    for drop in [&schema, &other] {
        session
            .execute(&format!("drop schema {drop} cascade"), 10)
            .await
            .unwrap();
    }
    session.close().await;
}

#[tokio::test]
async fn reads_exclusion_constraints() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_test_excl_{}", std::process::id());
    let session = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!(
            "create table {schema}.rooms (during tsrange, exclude using gist (during with &&))"
        ),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }
    assert_eq!(
        session.constraints(&schema, "rooms").await.unwrap(),
        vec![Constraint {
            name: Some("rooms_during_excl".into()),
            kind: ConstraintKind::Exclusion,
            columns: vec!["during".into()],
            references: None,
            definition: Some("USING gist (during WITH &&)".into()),
        }]
    );
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
    session.close().await;
}

#[tokio::test]
async fn reads_routines_sequences_and_triggers() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_test_obj_{}", std::process::id());
    let session = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!("create table {schema}.users (id serial primary key, name text)"),
        format!("create sequence {schema}.tickets as integer"),
        format!(
            "create function {schema}.add(a integer, b integer) returns integer language sql as 'select a + b'"
        ),
        format!(
            "create function {schema}.add(a text, b text) returns text language sql as 'select a || b'"
        ),
        format!("create procedure {schema}.reset(keep boolean) language sql as 'select 1'"),
        format!(
            "create function {schema}.stamp() returns trigger language plpgsql \
             as 'begin return new; end'"
        ),
        format!(
            "create trigger users_stamp before insert or update on {schema}.users \
             for each row execute function {schema}.stamp()"
        ),
        format!(
            "create trigger users_audit after truncate on {schema}.users \
             for each statement execute function {schema}.stamp()"
        ),
        format!("alter table {schema}.users disable trigger users_audit"),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }
    let function = |arguments: &str, result: &str| Routine {
        name: "add".into(),
        kind: RoutineKind::Function,
        arguments: arguments.into(),
        result: Some(result.into()),
    };
    assert_eq!(
        session.routines(&schema).await.unwrap(),
        vec![
            function("a integer, b integer", "integer"),
            function("a text, b text", "text"),
            Routine {
                name: "reset".into(),
                kind: RoutineKind::Procedure,
                arguments: "IN keep boolean".into(),
                result: None,
            },
            Routine {
                name: "stamp".into(),
                arguments: String::new(),
                ..function("", "trigger")
            },
        ]
    );
    assert_eq!(
        session.sequences(&schema).await.unwrap(),
        vec![
            Sequence {
                name: "tickets".into(),
                data_type: Some("integer".into()),
            },
            Sequence {
                name: "users_id_seq".into(),
                data_type: Some("integer".into()),
            },
        ]
    );
    assert_eq!(
        session.triggers(&schema, "users").await.unwrap(),
        vec![
            Trigger {
                name: "users_audit".into(),
                timing: "after".into(),
                events: vec!["truncate".into()],
                statement: true,
                enabled: false,
            },
            Trigger {
                name: "users_stamp".into(),
                timing: "before".into(),
                events: vec!["insert".into(), "update".into()],
                statement: false,
                enabled: true,
            },
        ]
    );
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
    session.close().await;
}

#[tokio::test]
async fn foreign_keys_to_partitioned_tables_show_once() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_test_part_{}", std::process::id());
    let session = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!(
            "create table {schema}.ev (id int, r int, primary key (id, r)) partition by list (r)"
        ),
        format!("create table {schema}.ev1 partition of {schema}.ev for values in (1)"),
        format!("create table {schema}.ev2 partition of {schema}.ev for values in (2)"),
        format!(
            "create table {schema}.po (eid int, er int, foreign key (eid, er) references {schema}.ev) \
             partition by list (er)"
        ),
        format!("create table {schema}.po1 partition of {schema}.po for values in (1)"),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }
    let names = |constraints: Vec<Constraint>| -> Vec<Option<String>> {
        constraints
            .into_iter()
            .filter(|c| c.kind == ConstraintKind::ForeignKey)
            .map(|c| c.name)
            .collect()
    };
    let key = [Some("po_eid_er_fkey".to_owned())];
    // One per declared key, not one per referenced partition; the partition
    // shows the key it inherits.
    for table in ["po", "po1"] {
        assert_eq!(
            names(session.constraints(&schema, table).await.unwrap()),
            key,
            "{table}"
        );
    }
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
    session.close().await;
}

#[tokio::test]
async fn wrong_password_is_explained() {
    let (config, _) = require_postgres!();
    let target = ConnectTarget::Postgres {
        config,
        password: Some("definitely-wrong".to_owned()).into(),
    };
    let err = test_connection(&target).await.unwrap_err();
    assert!(
        err.message.contains("password authentication failed"),
        "{err}"
    );
    assert!(err.auth_failed, "a rejected password is an auth failure");
}

#[tokio::test]
async fn missing_password_is_an_auth_failure() {
    let (config, _) = require_postgres!();
    let err = test_connection(&ConnectTarget::Postgres {
        config,
        password: None.into(),
    })
    .await
    .unwrap_err();
    assert!(err.auth_failed, "{err}");
}

#[tokio::test]
async fn unknown_database_is_not_an_auth_failure() {
    let (mut config, password) = require_postgres!();
    config.database = "querymoon_no_such_database".into();
    let err = test_connection(&ConnectTarget::Postgres { config, password })
        .await
        .unwrap_err();
    assert!(!err.auth_failed, "{err}");
}

#[tokio::test]
async fn test_connection_reports_version() {
    let (config, password) = require_postgres!();
    let version = test_connection(&ConnectTarget::Postgres { config, password })
        .await
        .unwrap();
    assert!(version.starts_with("PostgreSQL "), "{version}");
}

async fn connect() -> Option<Session> {
    let (config, password) = target()?;
    Some(
        Session::connect(&ConnectTarget::Postgres { config, password })
            .await
            .unwrap(),
    )
}

macro_rules! require_session {
    () => {
        match connect().await {
            Some(s) => s,
            None => return,
        }
    };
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
async fn selects_typed_values_as_text() {
    let session = require_session!();
    let (columns, page) = rows(
        session
            .execute(
                "select 1::int4 as i, 12345678901234567890::numeric as big, true as yes, \
                 '{\"a\": [1]}'::jsonb as doc, '\\x0aff'::bytea as bin, \
                 '2026-01-02 03:04:05+00'::timestamptz at time zone 'UTC' as ts, \
                 'text' as t, null::text as nothing, array[1,2] as arr",
                10,
            )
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
            ("i", "int4", ColumnKind::Number),
            ("big", "numeric", ColumnKind::Number),
            ("yes", "bool", ColumnKind::Bool),
            ("doc", "jsonb", ColumnKind::Json),
            ("bin", "bytea", ColumnKind::Binary),
            ("ts", "timestamp", ColumnKind::Temporal),
            ("t", "text", ColumnKind::Text),
            ("nothing", "text", ColumnKind::Text),
            ("arr", "_int4", ColumnKind::Text),
        ]
    );
    assert_eq!(
        cells(&page.rows[0]),
        [
            Some("1"),
            Some("12345678901234567890"),
            Some("true"),
            Some("{\"a\": [1]}"),
            Some("\\x0aff"),
            Some("2026-01-02 03:04:05"),
            Some("text"),
            None,
            Some("{1,2}"),
        ]
    );
    assert!(!page.more);
}

#[tokio::test]
async fn statements_without_results_and_transactions() {
    let session = require_session!();
    let table = format!("querymoon_exec_{}", std::process::id());
    assert_eq!(
        session
            .execute(&format!("create temp table {table} (x int)"), 10)
            .await
            .unwrap(),
        Outcome::Done {
            command: "CREATE".into(),
            rows_affected: None
        }
    );
    assert_eq!(
        session
            .execute(&format!("insert into {table} values (1), (2), (3)"), 10)
            .await
            .unwrap(),
        Outcome::Done {
            command: "INSERT".into(),
            rows_affected: Some(3)
        }
    );
    session.execute("begin", 10).await.unwrap();
    session
        .execute(&format!("delete from {table}"), 10)
        .await
        .unwrap();
    session.execute("rollback", 10).await.unwrap();
    let (_, page) = rows(
        session
            .execute(&format!("select count(*) from {table}"), 10)
            .await
            .unwrap(),
    );
    assert_eq!(cells(&page.rows[0]), [Some("3")]);
}

#[tokio::test]
async fn pages_through_large_results() {
    let session = require_session!();
    let (_, first) = rows(
        session
            .execute("select n from generate_series(1, 1200) n", 500)
            .await
            .unwrap(),
    );
    assert_eq!(first.rows.len(), 500);
    assert!(first.more);
    // Metadata uses its own connection, so it works while the result is open.
    let schemas = session.schemas().await.unwrap();
    assert!(schemas.iter().any(|s| s == "public"), "{schemas:?}");
    let second = session.fetch(500).await.unwrap();
    assert_eq!(cells(&second.rows[0]), [Some("501")]);
    let third = session.fetch(500).await.unwrap();
    assert_eq!(third.rows.len(), 200);
    assert!(!third.more);
    assert!(session.fetch(500).await.is_err());
}

#[tokio::test]
async fn long_values_are_clipped_for_the_grid_and_full_on_request() {
    let session = require_session!();
    let sql = "select repeat('x', 20000), decode(repeat('ab', 8000), 'hex')";
    let (_, page) = rows(session.execute(sql, 10).await.unwrap());
    let text = page.rows[0][0].as_deref().unwrap();
    assert_eq!(text.chars().count(), MAX_CELL_CHARS + 1);
    assert!(text.ends_with('…'));
    let bytes = page.rows[0][1].as_deref().unwrap();
    assert!(bytes.ends_with('…'));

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
    let full = format!("\\x{}", "ab".repeat(8000));
    assert_eq!(page.rows[0][1].as_deref(), Some(full.as_str()));

    // Later pages follow the choice made at execution.
    let (_, first) = rows(
        session
            .execute_with(
                "select repeat('y', 12000) from generate_series(1, 3)",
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
}

#[tokio::test]
async fn data_modifying_statements_run_to_completion() {
    let session = require_session!();
    let schema = format!("querymoon_dml_{}", std::process::id());
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!("create table {schema}.t (n int)"),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }
    let rows_total = MAX_MODIFYING_ROWS + 5;
    // More rows than one page: the statement still ends (and commits) at once.
    let (_, page) = rows(
        session
            .execute(
                &format!(
                    "insert into {schema}.t select generate_series(1, {rows_total}) returning n"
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
    // Visible to another connection, so committed and not locked.
    let other = connect().await.unwrap();
    let (_, count) = rows(
        other
            .execute(&format!("select count(*) from {schema}.t"), 10)
            .await
            .unwrap(),
    );
    assert_eq!(
        cells(&count.rows[0]),
        [Some(rows_total.to_string().as_str())]
    );

    // A data-modifying CTE as well; a small result keeps all rows.
    let (_, page) = rows(
        session
            .execute(
                &format!(
                    "with d as (delete from {schema}.t where n <= 20 returning n) select n from d"
                ),
                10,
            )
            .await
            .unwrap(),
    );
    assert_eq!(page.rows.len(), 20);
    assert_eq!(page.rows_dropped, None);
    assert!(!page.more);
    other
        .execute(&format!("update {schema}.t set n = n where n = 21"), 10)
        .await
        .unwrap();
    other.close().await;
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
}

#[tokio::test]
async fn running_a_statement_closes_a_huge_open_result() {
    let session = require_session!();
    // Far more rows than are ever read: closing must not read them all.
    let (_, page) = rows(
        session
            .execute("select n from generate_series(1, 100000000) n", 100)
            .await
            .unwrap(),
    );
    assert!(page.more);
    let next = tokio::time::timeout(Duration::from_secs(20), session.execute("select 2", 10))
        .await
        .expect("closing the open result is quick")
        .unwrap();
    assert_eq!(cells(&rows(next).1.rows[0]), [Some("2")]);
    assert!(session.fetch(10).await.is_err());
}

#[tokio::test]
async fn errors_point_at_the_position() {
    let session = require_session!();
    let sql = "select ä, * frm pg_class";
    let err = session.execute(sql, 10).await.unwrap_err();
    assert!(err.message.contains("syntax error"), "{err}");
    assert_eq!(err.position, sql.find("frm"));
    let err = session.execute("select 1/0", 10).await.unwrap_err();
    assert!(err.message.contains("division by zero"), "{err}");
    // The session still works.
    assert!(session.execute("select 1", 10).await.is_ok());
}

#[tokio::test]
async fn cancels_a_running_statement() {
    let session = std::sync::Arc::new(require_session!());
    session.canceller().cancel().await; // Nothing executed yet: no-op.
    session.execute("select 1", 1).await.unwrap();
    let canceller = session.canceller();
    let running = {
        let session = std::sync::Arc::clone(&session);
        tokio::spawn(async move { session.execute("select pg_sleep(30)", 10).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    canceller.cancel().await;
    let err = tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("cancelled in time")
        .unwrap()
        .unwrap_err();
    assert!(err.message.contains("cancel"), "{err}");
    assert!(session.execute("select 1", 1).await.is_ok());
    assert_eq!(session.dialect(), querymoon_db::split::Dialect::Postgres);
}

#[tokio::test]
async fn closing_a_huge_open_result_is_quick() {
    let session = require_session!();
    session.close_result().await; // Nothing executed yet: no-op.
    let (_, page) = rows(
        session
            .execute("select n from generate_series(1, 100000000) n", 100)
            .await
            .unwrap(),
    );
    assert!(page.more);
    tokio::time::timeout(Duration::from_secs(20), session.close_result())
        .await
        .expect("closing is quick");
    assert!(session.fetch(10).await.is_err());
    assert!(session.execute("select 1", 1).await.is_ok());
}

#[tokio::test]
async fn checks_statements_without_running_them() {
    use querymoon_db::driver::Severity;
    let session = require_session!();
    let table = format!("querymoon_check_{}", std::process::id());
    session
        .execute(&format!("create temp table {table} (x int)"), 1)
        .await
        .unwrap();
    assert_eq!(session.check("select 1").await.unwrap(), None);
    // The check runs on the metadata connection: the temp table (execution
    // connection) is unknown there, which is a warning, not an error.
    let problem = session
        .check(&format!("select x from {table}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(problem.severity, Severity::Warning);
    assert!(
        problem.message.contains("does not exist"),
        "{}",
        problem.message
    );
    // Nothing runs.
    assert_eq!(session.check("select pg_sleep(30)").await.unwrap(), None);
    let sql = "select ä, * frm pg_class";
    let problem = session.check(sql).await.unwrap().unwrap();
    assert_eq!(problem.severity, Severity::Error);
    assert_eq!(problem.position, sql.find("frm"));
    let problem = session
        .check("select nope from pg_class")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(problem.severity, Severity::Warning);
    assert!(problem.position.is_some());
}

#[tokio::test]
async fn loads_the_catalog() {
    let session = require_session!();
    let schema = format!("querymoon_cat_{}", std::process::id());
    // Schemas left behind by earlier runs that failed before cleaning up.
    let (_, leftovers) = rows(
        session
            .execute(
                "select string_agg(format('drop schema %I cascade', nspname), '; ') \
                 from pg_namespace where nspname like 'querymoon\\_cat\\_%'",
                1,
            )
            .await
            .unwrap(),
    );
    if let Some(Some(drops)) = leftovers.rows.first().and_then(|r| r.first()) {
        for drop in drops.split("; ") {
            session.execute(drop, 1).await.unwrap();
        }
    }
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!(
            "create table {schema}.users (id bigint primary key, name text not null default 'x', note varchar(20))"
        ),
        format!("comment on table {schema}.users is 'People'"),
        format!("comment on column {schema}.users.name is 'Full name'"),
        format!("create view {schema}.names as select name from {schema}.users"),
        format!("create function {schema}.twice(n int) returns int language sql as 'select n * 2'"),
    ] {
        session.execute(&sql, 1).await.unwrap();
    }
    let catalog = session.catalog().await.unwrap();
    assert!(
        catalog.search_path.iter().any(|s| s == "public"),
        "{:?}",
        catalog.search_path
    );
    let (_, users) = catalog.relation(Some(&schema), "users").unwrap();
    assert_eq!(users.comment.as_deref(), Some("People"));
    let names: Vec<&str> = users.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "name", "note"]);
    let name = &users.columns[1];
    assert_eq!(name.data_type, "text");
    assert!(!name.nullable);
    assert_eq!(name.default.as_deref(), Some("'x'::text"));
    assert_eq!(name.comment.as_deref(), Some("Full name"));
    assert!(users.columns[0].primary_key);
    assert!(!users.columns[1].primary_key);
    assert_eq!(users.columns[2].data_type, "character varying(20)");
    let (_, view) = catalog.relation(Some(&schema), "names").unwrap();
    assert_eq!(view.kind, RelationKind::View);
    assert_eq!(view.columns.len(), 1);
    let twice = catalog
        .functions
        .iter()
        .find(|f| f.name == "twice" && f.schema == schema)
        .unwrap();
    assert_eq!(twice.arguments, "n integer");
    assert_eq!(twice.result, "integer");
    // Built-ins are there, internal ones are not.
    assert!(
        catalog
            .functions
            .iter()
            .any(|f| f.name == "lower" && f.schema == "pg_catalog")
    );
    assert!(!catalog.functions.iter().any(|f| f.name == "int4in"));
    session
        .execute(&format!("drop schema {schema} cascade"), 1)
        .await
        .unwrap();
}

/// The result panel sorts by wrapping statements (see the app's `sorted_sql`).
#[tokio::test]
async fn wrapped_statements_sort_with_ctes_and_values() {
    let session = require_session!();
    for (inner, first) in [
        (
            "with x as (select 1 as a union all select 2) select a from x",
            "2",
        ),
        ("values (1), (3), (2)", "3"),
        (
            "select n from generate_series(1, 5) n -- trailing comment",
            "5",
        ),
    ] {
        let sql = format!("select * from (\n{inner}\n) as querymoon_sorted order by 1 desc");
        let (_, page) = rows(session.execute(&sql, 10).await.unwrap());
        assert_eq!(cells(&page.rows[0]), [Some(first)], "{inner}");
    }
}

/// `PostgreSQL` has no arguments for a function dropped while the query runs.
#[tokio::test]
async fn loads_functions_while_others_are_dropped() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_drops_{}", std::process::id());
    let session = Session::connect(&target).await.unwrap();
    let other = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!("create function {schema}.kept(n int) returns int language sql as 'select n'"),
    ] {
        session.execute(&sql, 1).await.unwrap();
    }
    let each = |action: &str| {
        format!("do $$ begin for i in 1..200 loop execute format('{action}', i); end loop; end $$")
    };
    let create = each(&format!(
        "create function {schema}.f%s(n int) returns int language sql as ''select 1''"
    ));
    let drop = each(&format!("drop function {schema}.f%s(int)"));
    let loaded = std::cell::Cell::new(false);
    let load = async {
        for _ in 0..100 {
            let catalog = session.catalog().await.unwrap();
            assert!(
                catalog
                    .functions
                    .iter()
                    .any(|f| f.schema == schema && f.name == "kept" && f.arguments == "n integer")
            );
            let routines = session.routines(&schema).await.unwrap();
            assert!(routines.iter().any(|r| r.name == "kept"));
        }
        loaded.set(true);
    };
    // Not cancelled: the server would go on with the statement during cleanup.
    let churn = async {
        while !loaded.get() {
            other.execute(&create, 1).await.unwrap();
            other.execute(&drop, 1).await.unwrap();
        }
    };
    tokio::join!(load, churn);
    drop_schema(&target, &schema).await;
}

/// `PostgreSQL` has no definition for a constraint or index dropped while the
/// query runs.
#[tokio::test]
async fn loads_constraints_and_indexes_while_others_are_dropped() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let schema = format!("querymoon_detail_drops_{}", std::process::id());
    let session = Session::connect(&target).await.unwrap();
    let other = Session::connect(&target).await.unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!("create table {schema}.t (n int constraint kept check (n > 0))"),
        format!("create index kept_index on {schema}.t (n)"),
    ] {
        session.execute(&sql, 1).await.unwrap();
    }
    // Every commit is a chance to race.
    let each = |action: String| {
        format!(
            "do $$ begin for i in 1..200 loop \
             execute format('{action}', i); commit; \
             end loop; end $$"
        )
    };
    // Apart, because slow index builds leave few chances for constraints.
    for (create, drop) in [
        (
            format!("alter table {schema}.t add constraint c%s check (n > 0)"),
            format!("alter table {schema}.t drop constraint c%s"),
        ),
        (
            format!("create index i%s on {schema}.t (n)"),
            format!("drop index {schema}.i%s"),
        ),
    ] {
        let (create, drop) = (each(create), each(drop));
        let loaded = std::cell::Cell::new(false);
        let load = async {
            for _ in 0..100 {
                let constraints = session.constraints(&schema, "t").await.unwrap();
                assert!(
                    constraints
                        .iter()
                        .any(|c| c.name.as_deref() == Some("kept"))
                );
                let indexes = session.indexes(&schema, "t").await.unwrap();
                assert!(indexes.iter().any(|i| i.name == "kept_index"));
            }
            loaded.set(true);
        };
        // Not cancelled: the server would go on with the statement during cleanup.
        let churn = async {
            while !loaded.get() {
                other.execute(&create, 1).await.unwrap();
                other.execute(&drop, 1).await.unwrap();
            }
        };
        tokio::join!(load, churn);
    }
    drop_schema(&target, &schema).await;
}

async fn drop_schema(target: &ConnectTarget, schema: &str) {
    let session = Session::connect(target).await.unwrap();
    session
        .execute(&format!("drop schema {schema} cascade"), 1)
        .await
        .unwrap();
}

#[tokio::test]
async fn default_schema_applies_to_running_checking_and_the_catalog() {
    let (mut config, password) = require_postgres!();
    let schema = format!("querymoon_ds_{}", std::process::id());
    let setup = Session::connect(&ConnectTarget::Postgres {
        config: config.clone(),
        password: password.clone(),
    })
    .await
    .unwrap();
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!("create table {schema}.only_here (x int)"),
    ] {
        setup.execute(&sql, 1).await.unwrap();
    }
    config.default_schema = Some(schema.clone());
    let session = Session::connect(&ConnectTarget::Postgres { config, password })
        .await
        .unwrap();
    assert!(session.execute("select x from only_here", 1).await.is_ok());
    assert_eq!(
        session.check("select x from only_here").await.unwrap(),
        None
    );
    let catalog = session.catalog().await.unwrap();
    assert_eq!(catalog.search_path.first(), Some(&schema));
    // The user's own SET wins on the execution connection...
    session
        .execute("set search_path to public", 1)
        .await
        .unwrap();
    assert!(session.execute("select x from only_here", 1).await.is_err());
    // ...until the default is set again (or the connection is reopened).
    session
        .set_default_schema(Some(schema.clone()))
        .await
        .unwrap();
    assert!(session.execute("select x from only_here", 1).await.is_ok());
    // Clearing it goes back to the server default.
    session.set_default_schema(None).await.unwrap();
    assert!(session.execute("select x from only_here", 1).await.is_err());
    assert!(
        session
            .check("select x from only_here")
            .await
            .unwrap()
            .is_some()
    );
    setup
        .execute(&format!("drop schema {schema} cascade"), 1)
        .await
        .unwrap();
}

/// The schema statements on the execution connection resolve against.
async fn current_schema(session: &Session) -> String {
    let (_, page) = rows(session.execute("select current_schema()", 1).await.unwrap());
    page.rows[0][0].clone().unwrap()
}

#[tokio::test]
async fn default_schema_set_in_a_transaction_survives_its_end() {
    let (config, password) = require_postgres!();
    let schema = format!("querymoon_dstx_{}", std::process::id());
    let session = Session::connect(&ConnectTarget::Postgres { config, password })
        .await
        .unwrap();
    session
        .execute(&format!("drop schema if exists {schema} cascade"), 1)
        .await
        .unwrap();
    session
        .execute(&format!("create schema {schema}"), 1)
        .await
        .unwrap();
    assert_eq!(current_schema(&session).await, "public");

    // Set while a transaction is open: in effect inside it, and still after a
    // rollback (which undoes a `SET` made in the transaction).
    session.begin().await.unwrap();
    session
        .set_default_schema(Some(schema.clone()))
        .await
        .unwrap();
    assert_eq!(current_schema(&session).await, schema);
    // A `SET` of the user's in the transaction stays while it is open.
    session
        .execute("set search_path to public", 1)
        .await
        .unwrap();
    assert_eq!(current_schema(&session).await, "public");
    session.rollback().await.unwrap();
    assert_eq!(current_schema(&session).await, schema);

    // Ended by the SQL itself, with commit.
    session.set_default_schema(None).await.unwrap();
    session.execute("begin", 1).await.unwrap();
    assert_eq!(current_schema(&session).await, "public");
    session
        .set_default_schema(Some(schema.clone()))
        .await
        .unwrap();
    assert_eq!(current_schema(&session).await, schema);
    session.execute("commit", 1).await.unwrap();
    assert_eq!(current_schema(&session).await, schema);
    // Once it is in effect for good, a `SET` of the user's wins again.
    session
        .execute("set search_path to public", 1)
        .await
        .unwrap();
    assert_eq!(current_schema(&session).await, "public");

    // Set while the transaction has failed: the server refuses the `SET`
    // too, so it is set after the rollback.
    session.execute("begin", 1).await.unwrap();
    assert!(session.execute("select 1/0", 1).await.is_err());
    session
        .set_default_schema(Some(schema.clone()))
        .await
        .unwrap();
    let refused = session.execute("select 1", 1).await.unwrap_err();
    assert!(refused.message.contains("aborted"), "{}", refused.message);
    session.execute("rollback", 1).await.unwrap();
    assert_eq!(current_schema(&session).await, schema);

    session
        .execute(&format!("drop schema {schema} cascade"), 1)
        .await
        .unwrap();
}

#[tokio::test]
async fn default_schema_survives_the_apps_transaction_control() {
    let (config, password) = require_postgres!();
    let schema = format!("querymoon_dsac_{}", std::process::id());
    let session = Session::connect(&ConnectTarget::Postgres { config, password })
        .await
        .unwrap();
    session
        .execute(&format!("drop schema if exists {schema} cascade"), 1)
        .await
        .unwrap();
    session
        .execute(&format!("create schema {schema}"), 1)
        .await
        .unwrap();

    // With auto-commit off the app begins a transaction before every run, so
    // the default is never applied outside one by a statement: rollback and
    // begin must bring it back.
    session.begin().await.unwrap();
    session
        .set_default_schema(Some(schema.clone()))
        .await
        .unwrap();
    assert_eq!(current_schema(&session).await, schema);
    session.rollback().await.unwrap();
    session.begin().await.unwrap();
    assert_eq!(current_schema(&session).await, schema);
    session.rollback().await.unwrap();

    // The same, ended by commit.
    session.set_default_schema(None).await.unwrap();
    session.begin().await.unwrap();
    assert_eq!(current_schema(&session).await, "public");
    session
        .set_default_schema(Some(schema.clone()))
        .await
        .unwrap();
    assert_eq!(current_schema(&session).await, schema);
    session.commit().await.unwrap();
    session.begin().await.unwrap();
    assert_eq!(current_schema(&session).await, schema);
    session.rollback().await.unwrap();

    // Changed between runs (no statement since): begin applies it for good.
    session.set_default_schema(None).await.unwrap();
    session.begin().await.unwrap();
    assert_eq!(current_schema(&session).await, "public");
    session.rollback().await.unwrap();
    assert_eq!(current_schema(&session).await, "public");

    session
        .execute(&format!("drop schema {schema} cascade"), 1)
        .await
        .unwrap();
}

#[test]
fn search_path_statements_quote_the_schema() {
    use querymoon_db::driver::search_path_sql;
    assert_eq!(
        search_path_sql(Some("shop")),
        "set search_path to \"shop\", public"
    );
    assert_eq!(
        search_path_sql(Some("we\"ird")),
        "set search_path to \"we\"\"ird\", public"
    );
    assert_eq!(search_path_sql(Some("public")), "set search_path to public");
    assert_eq!(search_path_sql(None), "set search_path to default");
}

#[tokio::test]
async fn transaction_state_comes_from_the_server() {
    let session = require_session!();
    // Before anything ran there is no execution connection, so no transaction.
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
    let table = format!("querymoon_tx_{}", std::process::id());
    session
        .execute(&format!("create temp table {table} (x int)"), 10)
        .await
        .unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
    // Committing or rolling back without a transaction does nothing.
    session.commit().await.unwrap();
    session.rollback().await.unwrap();

    session.begin().await.unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Active
    );
    session
        .execute(&format!("insert into {table} values (1)"), 10)
        .await
        .unwrap();
    session.commit().await.unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );

    // Opened by the SQL itself, failed by an error: commit is refused.
    session.execute("begin", 10).await.unwrap();
    session
        .execute(&format!("insert into {table} values (2)"), 10)
        .await
        .unwrap();
    assert!(session.execute("select 1/0", 10).await.is_err());
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Failed
    );
    let refused = session.commit().await.unwrap_err();
    assert_eq!(refused.0, FAILED_TRANSACTION);
    session.rollback().await.unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
    let (_, page) = rows(
        session
            .execute(&format!("select count(*) from {table}"), 10)
            .await
            .unwrap(),
    );
    assert_eq!(
        cells(&page.rows[0]),
        [Some("1")],
        "the failed insert is gone"
    );
}

#[tokio::test]
async fn closing_an_open_result_keeps_the_transaction() {
    let session = require_session!();
    let table = format!("querymoon_tx_open_{}", std::process::id());
    let big = "select n from generate_series(1, 100000) n";
    session
        .execute(&format!("create temp table {table} (x int)"), 10)
        .await
        .unwrap();
    session.begin().await.unwrap();
    session
        .execute(&format!("insert into {table} values (1)"), 10)
        .await
        .unwrap();
    let (_, page) = rows(session.execute(big, 10).await.unwrap());
    assert!(page.more);
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Active,
        "known while the result is open"
    );
    // The next statement cancels the open query; the transaction survives.
    session
        .execute(&format!("insert into {table} values (2)"), 10)
        .await
        .unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Active
    );
    // Read to the end, a result inside the transaction leaves it as it was.
    let (_, page) = rows(
        session
            .execute("select n from generate_series(1, 15) n", 10)
            .await
            .unwrap(),
    );
    assert!(page.more);
    assert!(!session.fetch(10).await.unwrap().more);
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Active
    );
    // Commit closes an open result first.
    rows(session.execute(big, 10).await.unwrap());
    session.commit().await.unwrap();
    let (_, page) = rows(
        session
            .execute(&format!("select count(*) from {table}"), 10)
            .await
            .unwrap(),
    );
    assert_eq!(cells(&page.rows[0]), [Some("2")]);
    // Outside a transaction an open result needs no savepoint.
    rows(session.execute(big, 10).await.unwrap());
    session.close_result().await;
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
}

#[tokio::test]
async fn columns_know_their_table_column() {
    use querymoon_db::driver::SourceColumn;
    let session = require_session!();
    let schema = format!("querymoon_origin_{}", std::process::id());
    for sql in [
        format!("drop schema if exists {schema} cascade"),
        format!("create schema {schema}"),
        format!("create table {schema}.items (id int primary key, \"Name\" text)"),
        format!("create view {schema}.names as select \"Name\" from {schema}.items"),
    ] {
        session.execute(&sql, 10).await.unwrap();
    }
    let source = |table: &str, column: &str| {
        Some(SourceColumn {
            schema: schema.clone(),
            table: table.into(),
            column: column.into(),
        })
    };
    for (sql, expected) in [
        (
            format!("select id, \"Name\" as label, 1 as one from {schema}.items"),
            vec![source("items", "id"), source("items", "Name"), None],
        ),
        // Sorting wraps the statement in a subquery: the origin stays.
        (
            format!("select * from (select \"Name\" from {schema}.items) as s order by 1"),
            vec![source("items", "Name")],
        ),
        // A view is the origin, not its table.
        (
            format!("select * from {schema}.names"),
            vec![source("names", "Name")],
        ),
    ] {
        let (columns, _) = rows(session.execute(&sql, 10).await.unwrap());
        let origins: Vec<_> = columns.iter().map(|c| c.origin.clone()).collect();
        assert_eq!(
            session.source_columns(&origins).await.unwrap(),
            expected,
            "{sql}"
        );
    }
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
}

#[tokio::test]
async fn updates_never_run_on_a_replaced_connection() {
    let session = require_session!();
    let other = require_session!();
    let table = format!("querymoon_gen_{}", std::process::id());
    session
        .execute(
            &format!("create table {table} (id int primary key, v text)"),
            1,
        )
        .await
        .unwrap();
    session
        .execute(&format!("insert into {table} values (1, 'a')"), 1)
        .await
        .unwrap();
    let update = format!("update {table} set v = 'b' where id = 1");
    let generation = session.exec_generation();
    assert_eq!(
        session.execute_update(&update, generation).await.unwrap(),
        1
    );
    // The execution connection dies: the update does not reconnect.
    let (_, page) = rows(session.execute("select pg_backend_pid()", 1).await.unwrap());
    let pid = page.rows[0][0].clone().unwrap();
    other
        .execute(&format!("select pg_terminate_backend({pid})"), 1)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let err = session
        .execute_update(&update, generation)
        .await
        .unwrap_err();
    assert_eq!(err.message, "the connection to the server was lost");
    assert_eq!(session.exec_generation(), generation);
    // Anything else reconnects; the old generation stays refused.
    session.execute("select 1", 1).await.unwrap();
    assert_eq!(session.exec_generation(), generation + 1);
    assert!(session.execute_update(&update, generation).await.is_err());
    assert_eq!(
        session
            .execute_update(&update, generation + 1)
            .await
            .unwrap(),
        1
    );
    other
        .execute(&format!("drop table {table}"), 1)
        .await
        .unwrap();
}

/// The backend pid of the session's execution connection.
async fn backend_pid(session: &Session) -> String {
    let (_, page) = rows(session.execute("select pg_backend_pid()", 1).await.unwrap());
    page.rows[0][0].clone().unwrap()
}

/// Terminates backend `pid` from `other`.
async fn terminate(other: &Session, pid: &str) {
    other
        .execute(&format!("select pg_terminate_backend({pid})"), 1)
        .await
        .unwrap();
}

/// Terminates the execution connection of `session` from `other` and waits
/// until the client has seen it.
async fn terminate_execution(session: &Session, other: &Session) {
    let pid = backend_pid(session).await;
    terminate(other, &pid).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// The rows in `table`, counted from `other`.
async fn count(other: &Session, table: &str) -> String {
    let (_, page) = rows(
        other
            .execute(&format!("select count(*) from {table}"), 1)
            .await
            .unwrap(),
    );
    page.rows[0][0].clone().unwrap()
}

/// The session refuses everything until the lost transaction is rolled back.
async fn assert_lost(session: &Session) {
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Lost
    );
    assert_eq!(session.commit().await.unwrap_err().0, LOST_TRANSACTION);
    let err = session.execute("select 1", 1).await.unwrap_err();
    assert_eq!(err.message, LOST_TRANSACTION);
    assert_eq!(session.begin().await.unwrap_err().0, LOST_TRANSACTION);
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Lost,
        "it stays lost"
    );
    session.rollback().await.unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
    session.execute("select 1", 1).await.unwrap();
}

#[tokio::test]
async fn a_transaction_lost_with_its_connection_stays_lost_until_rolled_back() {
    let session = require_session!();
    let other = require_session!();
    let table = format!("querymoon_lost_tx_{}", std::process::id());
    other
        .execute(&format!("drop table if exists {table}"), 1)
        .await
        .unwrap();
    other
        .execute(&format!("create table {table} (x int)"), 1)
        .await
        .unwrap();

    // Commit after the loss fails and says why; nothing was stored.
    session.begin().await.unwrap();
    session
        .execute(&format!("insert into {table} values (1)"), 1)
        .await
        .unwrap();
    terminate_execution(&session, &other).await;
    assert_eq!(session.commit().await.unwrap_err().0, LOST_TRANSACTION);
    assert_lost(&session).await;
    assert_eq!(count(&other, &table).await, "0");

    // Opened by SQL; the next statement finds the connection lost.
    session.execute("begin", 1).await.unwrap();
    session
        .execute(&format!("insert into {table} values (2)"), 1)
        .await
        .unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Active
    );
    terminate_execution(&session, &other).await;
    let err = session
        .execute(&format!("insert into {table} values (3)"), 1)
        .await
        .unwrap_err();
    assert_eq!(err.message, LOST_TRANSACTION);
    assert_lost(&session).await;
    assert_eq!(count(&other, &table).await, "0");

    // Lost without a transaction: it just reconnects.
    terminate_execution(&session, &other).await;
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
    session.execute("select 1", 1).await.unwrap();

    other
        .execute(&format!("drop table {table}"), 1)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_transaction_lost_while_a_statement_runs_is_reported_by_it() {
    let session = require_session!();
    let other = require_session!();
    session.begin().await.unwrap();
    let pid = backend_pid(&session).await;
    // No waiting: the statement gets the server's FATAL before the client
    // has seen the connection close.
    let (result, ()) = tokio::join!(session.execute("select pg_sleep(10)", 1), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        terminate(&other, &pid).await;
    });
    assert_eq!(result.unwrap_err().message, LOST_TRANSACTION);
    assert_lost(&session).await;
}

#[tokio::test]
async fn a_transaction_lost_while_paging_or_editing_is_reported() {
    let session = require_session!();
    let other = require_session!();

    // Paging an open result inside a transaction.
    session.begin().await.unwrap();
    let pid = backend_pid(&session).await;
    let (_, page) = rows(
        session
            .execute("select g from generate_series(1, 5000000) g", 10)
            .await
            .unwrap(),
    );
    assert!(page.more);
    terminate(&other, &pid).await;
    let err = loop {
        match session.fetch(10_000).await {
            Ok(page) => assert!(page.more, "the result ended before the loss"),
            Err(err) => break err,
        }
    };
    assert_eq!(err.0, LOST_TRANSACTION);
    assert_lost(&session).await;

    // An edited cell's UPDATE inside a transaction.
    let table = format!("querymoon_lost_edit_{}", std::process::id());
    other
        .execute(&format!("drop table if exists {table}"), 1)
        .await
        .unwrap();
    other
        .execute(&format!("create table {table} (id int, v text)"), 1)
        .await
        .unwrap();
    other
        .execute(&format!("insert into {table} values (1, 'a')"), 1)
        .await
        .unwrap();
    session.begin().await.unwrap();
    let pid = backend_pid(&session).await;
    let generation = session.exec_generation();
    terminate(&other, &pid).await;
    let update = format!("update {table} set v = 'b' where id = 1");
    assert!(session.execute_update(&update, generation).await.is_err());
    assert_lost(&session).await;
    other
        .execute(&format!("drop table {table}"), 1)
        .await
        .unwrap();
}

/// Runs `sql` on `session` and terminates its backend from `other` meanwhile.
async fn terminated_during(session: &Session, other: &Session, sql: &str) -> String {
    let pid = backend_pid(session).await;
    let (result, ()) = tokio::join!(session.execute(sql, 1), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        terminate(other, &pid).await;
    });
    result.unwrap_err().message
}

#[tokio::test]
async fn a_transaction_begun_or_ended_by_sql_in_a_run_counts_when_the_connection_is_lost() {
    let session = require_session!();
    let other = require_session!();
    let table = format!("querymoon_lost_run_{}", std::process::id());
    other
        .execute(&format!("drop table if exists {table}"), 1)
        .await
        .unwrap();
    other
        .execute(&format!("create table {table} (x int)"), 1)
        .await
        .unwrap();

    // Auto-commit: `begin; insert …; select pg_sleep(…)` in one run (the state
    // is not asked between its statements), lost during the sleep.
    session.execute("begin", 1).await.unwrap();
    session
        .execute(&format!("insert into {table} values (1)"), 1)
        .await
        .unwrap();
    let err = terminated_during(&session, &other, "select pg_sleep(10)").await;
    assert_eq!(err, LOST_TRANSACTION);
    assert_lost(&session).await;
    assert_eq!(count(&other, &table).await, "0");

    // Manual: `commit; select pg_sleep(…)` after a begun transaction: the work
    // was committed, so the loss is not a lost transaction.
    session.begin().await.unwrap();
    session
        .execute(&format!("insert into {table} values (2)"), 1)
        .await
        .unwrap();
    session.execute("commit", 1).await.unwrap();
    let err = terminated_during(&session, &other, "select pg_sleep(10)").await;
    assert_ne!(err, LOST_TRANSACTION);
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
    session.execute("select 1", 1).await.unwrap();
    assert_eq!(count(&other, &table).await, "1");

    other
        .execute(&format!("drop table {table}"), 1)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_connection_lost_during_the_commit_leaves_its_outcome_unknown() {
    let session = require_session!();
    let other = require_session!();
    let table = format!("querymoon_lost_commit_{}", std::process::id());
    other
        .execute(&format!("drop table if exists {table}"), 1)
        .await
        .unwrap();
    other
        .execute(&format!("create table {table} (x int)"), 1)
        .await
        .unwrap();
    // A deferred trigger keeps the commit busy, so the loss hits it in flight.
    other
        .execute(
            &format!(
                "create or replace function {table}_slow() returns trigger language plpgsql \
                 as $$ begin perform pg_sleep(10); return null; end $$"
            ),
            1,
        )
        .await
        .unwrap();
    other
        .execute(
            &format!(
                "create constraint trigger {table}_slow after insert on {table} \
                 deferrable initially deferred for each row execute function {table}_slow()"
            ),
            1,
        )
        .await
        .unwrap();

    for typed in [false, true] {
        session.begin().await.unwrap();
        session
            .execute(&format!("insert into {table} values (1)"), 1)
            .await
            .unwrap();
        let pid = backend_pid(&session).await;
        let commit = async {
            if typed {
                session
                    .execute("commit", 1)
                    .await
                    .map(drop)
                    .map_err(|e| e.message)
            } else {
                session.commit().await.map_err(|e| e.0)
            }
        };
        let (result, ()) = tokio::join!(commit, async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            terminate(&other, &pid).await;
        });
        assert_eq!(
            result.unwrap_err(),
            COMMIT_OUTCOME_UNKNOWN,
            "typed: {typed}"
        );
        // Not lost (it may have been committed): the session just goes on.
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle
        );
        session.execute("select 1", 1).await.unwrap();
    }
    // Here the server was stopped before it committed.
    assert_eq!(count(&other, &table).await, "0");

    other
        .execute(&format!("drop table {table}"), 1)
        .await
        .unwrap();
    other
        .execute(&format!("drop function {table}_slow()"), 1)
        .await
        .unwrap();
}

#[tokio::test]
async fn copy_with_the_client_stream_is_refused_and_keeps_the_transaction() {
    use querymoon_db::driver::Severity;
    let session = require_session!();
    let table = format!("querymoon_copy_{}", std::process::id());
    let file = format!("/tmp/{table}.csv");
    session
        .execute(&format!("create temp table {table} (x int)"), 10)
        .await
        .unwrap();
    session.begin().await.unwrap();
    session
        .execute(&format!("insert into {table} values (1), (2)"), 10)
        .await
        .unwrap();
    for sql in [
        format!("copy {table} from stdin"),
        format!("COPY {table} (x) FROM STDIN WITH (FORMAT csv, HEADER true)"),
        format!("copy (select x from {table}) to stdout"),
        format!("/* c */ Copy {table} To StdOut"),
    ] {
        let err = session.execute(&sql, 10).await.unwrap_err();
        assert!(err.message.contains("not supported"), "{sql}: {err}");
        let word = sql.to_ascii_lowercase().rfind("std").unwrap();
        assert_eq!(err.position, Some(word), "{sql}");
        // Live checks report it too, without asking the server.
        let problem = session.check(&sql).await.unwrap().unwrap();
        assert_eq!(problem.severity, Severity::Error, "{sql}");
        assert_eq!(problem.position, Some(word), "{sql}");
        // Nothing was sent: the connection and its transaction are intact.
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active,
            "{sql}"
        );
    }
    // COPY to and from a file on the server keeps working.
    let outcome = session
        .execute(&format!("copy {table} to '{file}' with (format csv)"), 10)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        Outcome::Done {
            command: "COPY".into(),
            rows_affected: Some(2),
        }
    );
    session
        .execute(&format!("copy {table} from '{file}' with (format csv)"), 10)
        .await
        .unwrap();
    session.commit().await.unwrap();
    let (_, page) = rows(
        session
            .execute(&format!("select count(*) from {table}"), 10)
            .await
            .unwrap(),
    );
    assert_eq!(cells(&page.rows[0]), [Some("4")]);
}

/// Runs each statement of `sql`.
async fn run_script(session: &Session, sql: &str) {
    for statement in querymoon_db::split::split(sql, querymoon_db::split::Dialect::Postgres) {
        let statement = statement.text(sql);
        session
            .execute(statement, 10)
            .await
            .unwrap_or_else(|e| panic!("{statement}: {e:?}"));
    }
}

/// The DDL of every kind of object; running it in an empty schema gives
/// objects with the same DDL.
#[tokio::test]
#[allow(clippy::too_many_lines)] // One scenario over every kind of object.
async fn shows_ddl_that_recreates_the_objects() {
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let session = Session::connect(&target).await.unwrap();
    let schema = format!("querymoon_ddl_{}", std::process::id());
    let setup = format!(
        "drop schema if exists {schema} cascade;
         create schema {schema};
         set search_path = {schema};
         create table parent (id int generated always as identity primary key,
           \"Code\" text collate \"C\" not null default 'x' unique,
           doubled int generated always as (id * 2) stored,
           check (id > 0));
         comment on table parent is 'the parent''s table';
         comment on column parent.\"Code\" is 'a code';
         create table child (id bigserial, parent_id int references parent (id) on delete cascade,
           note varchar(20)) with (fillfactor = 70);
         create index child_note on child (lower(note)) where note is not null;
         create function touch() returns trigger language plpgsql as $$ begin return new; end $$;
         comment on function touch() is 'touches';
         create trigger child_touch before insert or update on child
           for each row execute function touch();
         alter table child disable trigger child_touch;
         create procedure p(a int, inout b text) language sql as $$ select b $$;
         create sequence counter as int increment by 5 minvalue 10 maxvalue 1000 start with 20
           cache 3 cycle;
         create view parent_codes with (security_barrier) as select \"Code\" from parent;
         create materialized view counts as select count(*) as n from child;
         create index counts_n on counts (n);
         create table measures (at date not null, v int) partition by range (at);
         create table measures_2026 partition of measures
           for values from ('2026-01-01') to ('2027-01-01');
         create index measures_at on measures (at);
         create table base (a int);
         create table derived (b int) inherits (base);
         alter table parent enable row level security;
         create policy own on parent for select to public using (id > 1);
         create unlogged table scratch (x int);
         create table emp (id int primary key, boss int references emp (id), code int);
         alter table emp add constraint positive check (id > 0) not valid;
         create unique index emp_code on emp (code);
         alter table emp add constraint emp_code_ref foreign key (boss) references emp (code);
         create type mood as enum ('ok', 'meh');
         create function cheer(m mood) returns mood language sql as $$ select m $$;
         create table ticket (id bigint generated by default as identity
           (start with 1000 increment by 5 cache 2) primary key);"
    );
    run_script(&session, &setup).await;
    // Names come out qualified also when their schema is the default one.
    session
        .set_default_schema(Some(schema.clone()))
        .await
        .unwrap();
    let relation = |name: &str| DdlObject::Relation {
        schema: schema.clone(),
        name: name.into(),
    };
    let objects = [
        relation("parent"),
        relation("child"),
        relation("parent_codes"),
        relation("counts"),
        relation("measures"),
        relation("measures_2026"),
        relation("base"),
        relation("derived"),
        relation("scratch"),
        DdlObject::Routine {
            schema: schema.clone(),
            name: "touch".into(),
            routine_kind: RoutineKind::Function,
            arguments: String::new(),
        },
        DdlObject::Routine {
            schema: schema.clone(),
            name: "p".into(),
            routine_kind: RoutineKind::Procedure,
            arguments: "IN a integer, INOUT b text".into(),
        },
        DdlObject::Sequence {
            schema: schema.clone(),
            name: "counter".into(),
        },
        DdlObject::Sequence {
            schema: schema.clone(),
            name: "child_id_seq".into(),
        },
        DdlObject::Index {
            schema: schema.clone(),
            relation: "child".into(),
            name: "child_note".into(),
        },
        DdlObject::Index {
            schema: schema.clone(),
            relation: "parent".into(),
            name: "parent_pkey".into(),
        },
        DdlObject::Constraint {
            schema: schema.clone(),
            relation: "child".into(),
            name: "child_parent_id_fkey".into(),
            constraint_kind: ConstraintKind::ForeignKey,
        },
        DdlObject::Trigger {
            schema: schema.clone(),
            relation: "child".into(),
            name: "child_touch".into(),
        },
        relation("emp"),
        DdlObject::Index {
            schema: schema.clone(),
            relation: "emp".into(),
            name: "emp_pkey".into(),
        },
        // Arguments as the tree lists them: with the default schema on the
        // path, its types are not qualified.
        DdlObject::Routine {
            schema: schema.clone(),
            name: "cheer".into(),
            routine_kind: RoutineKind::Function,
            arguments: "m mood".into(),
        },
        relation("ticket"),
        DdlObject::Index {
            schema: schema.clone(),
            relation: "measures".into(),
            name: "measures_at".into(),
        },
    ];
    let ddl_of = |objects: &[DdlObject]| {
        let session = &session;
        let objects = objects.to_vec();
        async move {
            let mut ddl = Vec::new();
            for object in &objects {
                let statements = session
                    .ddl(object)
                    .await
                    .unwrap_or_else(|e| panic!("{object:?}: {e}"));
                ddl.push(querymoon_db::driver::ddl_text(&statements));
            }
            ddl
        }
    };
    let before = ddl_of(&objects).await;
    let unqualified = |text: &str| text.replace(&format!("{schema}."), "");
    assert_eq!(
        unqualified(&before[0]),
        "CREATE TABLE parent (\n    \
         id integer GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME parent_id_seq START WITH 1 \
         INCREMENT BY 1 MINVALUE 1 MAXVALUE 2147483647 CACHE 1) NOT NULL,\n    \
         \"Code\" text COLLATE \"C\" DEFAULT 'x'::text NOT NULL,\n    \
         doubled integer GENERATED ALWAYS AS (id * 2) STORED,\n    \
         CONSTRAINT parent_pkey PRIMARY KEY (id),\n    \
         CONSTRAINT \"parent_Code_key\" UNIQUE (\"Code\"),\n    \
         CONSTRAINT parent_id_check CHECK (id > 0)\n);\n\n\
         ALTER TABLE parent ENABLE ROW LEVEL SECURITY;\n\n\
         CREATE POLICY own ON parent AS PERMISSIVE FOR SELECT TO public\n    \
         USING ((id > 1));\n\n\
         COMMENT ON TABLE parent IS 'the parent''s table';\n\n\
         COMMENT ON COLUMN parent.\"Code\" IS 'a code';\n"
    );
    assert!(
        before[1].contains(&format!("REFERENCES {schema}.parent(id)")),
        "{}",
        before[1]
    );
    let child = unqualified(&before[1]);
    assert!(
        child.contains(
            "ALTER TABLE child ADD CONSTRAINT child_parent_id_fkey FOREIGN KEY (parent_id) \
             REFERENCES parent(id) ON DELETE CASCADE;\n"
        ),
        "{child}"
    );
    assert!(
        child.starts_with("CREATE SEQUENCE child_id_seq\n"),
        "{child}"
    );
    assert!(
        child.contains(
            "\n)\nWITH (fillfactor=70);\n\nALTER SEQUENCE child_id_seq OWNED BY child.id;\n"
        ),
        "{child}"
    );
    assert!(
        child.ends_with("ALTER TABLE child DISABLE TRIGGER child_touch;\n"),
        "{child}"
    );
    assert_eq!(
        unqualified(&before[13]),
        "CREATE INDEX child_note ON child USING btree (lower((note)::text)) \
         WHERE (note IS NOT NULL);\n"
    );
    assert_eq!(
        unqualified(&before[14]),
        "ALTER TABLE parent ADD CONSTRAINT parent_pkey PRIMARY KEY (id);\n"
    );
    assert!(unqualified(&before[9]).ends_with("COMMENT ON FUNCTION touch() IS 'touches';\n"));
    // Foreign keys (one needs a unique index of the table) and NOT VALID
    // constraints follow the indexes; an index is its own constraint only.
    let emp = unqualified(&before[17]);
    assert!(
        emp.ends_with(
            "CREATE UNIQUE INDEX emp_code ON emp USING btree (code);\n\n\
             ALTER TABLE emp ADD CONSTRAINT positive CHECK (id > 0) NOT VALID;\n\n\
             ALTER TABLE emp ADD CONSTRAINT emp_boss_fkey FOREIGN KEY (boss) REFERENCES emp(id);\n\n\
             ALTER TABLE emp ADD CONSTRAINT emp_code_ref FOREIGN KEY (boss) REFERENCES emp(code);\n"
        ),
        "{emp}"
    );
    // A partitioned table's index is created on its partitions too (not `ON
    // ONLY` the table, which would leave it invalid where partitions exist).
    let partitioned_index = "CREATE INDEX measures_at ON measures USING btree (at);\n";
    assert!(
        unqualified(&before[4]).ends_with(partitioned_index),
        "{}",
        before[4]
    );
    assert_eq!(unqualified(&before[21]), partitioned_index);
    run_script(
        &session,
        &format!("drop index {schema}.measures_at; {}", before[21]),
    )
    .await;
    let valid = session
        .execute(
            &format!(
                "select count(*) from pg_index i join pg_class c on c.oid = i.indexrelid \
                 join pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = '{schema}' and i.indisvalid \
                   and c.relname in ('measures_at', 'measures_2026_at_idx')"
            ),
            10,
        )
        .await
        .unwrap();
    let Outcome::Rows { page, .. } = valid else {
        panic!("{valid:?}")
    };
    assert_eq!(
        cells(&page.rows[0]),
        [Some("2")],
        "valid, also on the partition"
    );
    assert!(
        unqualified(&before[19])
            .starts_with("CREATE OR REPLACE FUNCTION cheer(m mood)\n RETURNS mood\n"),
        "{}",
        before[19]
    );
    assert!(
        unqualified(&before[20]).contains(
            "id bigint GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME ticket_id_seq \
             START WITH 1000 INCREMENT BY 5 MINVALUE 1 MAXVALUE 9223372036854775807 CACHE 2) \
             NOT NULL"
        ),
        "{}",
        before[20]
    );
    assert_eq!(
        unqualified(&before[18]),
        "ALTER TABLE emp ADD CONSTRAINT emp_pkey PRIMARY KEY (id);\n"
    );
    let aggregate = session
        .ddl(&DdlObject::Routine {
            schema: "pg_catalog".into(),
            name: "count".into(),
            routine_kind: RoutineKind::Function,
            arguments: "\"any\"".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        aggregate.0,
        "count is an aggregate function; its DDL cannot be shown"
    );
    let gone = session.ddl(&relation("gone")).await.unwrap_err();
    assert_eq!(gone.0, "gone no longer exists (refresh the connection)");

    // Running the DDL again (functions first, as the tables' triggers use
    // them) recreates the objects as they were.
    let replay = [9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7, 8, 17, 19, 20];
    run_script(
        &session,
        &format!(
            "drop schema {schema} cascade; create schema {schema}; \
             create type {schema}.mood as enum ('ok', 'meh')"
        ),
    )
    .await;
    for i in replay {
        run_script(&session, &before[i]).await;
    }
    assert_eq!(ddl_of(&objects).await, before);
    session
        .execute(&format!("drop schema {schema} cascade"), 10)
        .await
        .unwrap();
}

#[tokio::test]
async fn explain_join_and_lookup() {
    use querymoon_db::explain::{Mode, capture};
    let (config, password) = require_postgres!();
    let target = ConnectTarget::Postgres { config, password };
    let setup = Session::connect(&target).await.unwrap();
    let t = format!("qm_plan_{}", std::process::id());
    setup
        .execute(&format!("create table {t}(id int primary key, v int)"), 1)
        .await
        .unwrap();
    setup
        .execute(
            &format!("insert into {t} select i,i from generate_series(1,10000) i"),
            1,
        )
        .await
        .unwrap();
    for mode in [Mode::Estimate, Mode::Analyze] {
        for sql in [
            format!("select * from {t} a join {t} b on a.v=b.id"),
            format!("select substring(v::text from 1 for 3) from {t} where id=2"),
        ] {
            let p = capture(Session::connect(&target).await.unwrap(), &sql, mode)
                .await
                .unwrap();
            assert!(p.raw.contains("Node Type") && p.nodes[0].cost.is_some());
            assert_eq!(p.nodes[0].actual.is_some(), mode == Mode::Analyze);
            if sql.contains("join") {
                assert_eq!(p.nodes[1].parent, Some(0));
            } else {
                assert!(p.raw.contains("Index"));
            }
        }
    }
    let json = capture(
        Session::connect(&target).await.unwrap(),
        "select '{}'::jsonb @> '{}'::jsonb",
        Mode::Analyze,
    )
    .await
    .unwrap();
    assert_eq!(json.nodes[0].actual.as_deref(), Some("1"));
    // A real, decodable plan larger than the grid cell cap. Plain Explain
    // can plan a write without executing it.
    let marker = "x".repeat(MAX_CELL_CHARS + 100);
    let update = format!("update {t} set v=42 where v::text='{marker}'");
    let large = capture(
        Session::connect(&target).await.unwrap(),
        &update,
        Mode::Estimate,
    )
    .await
    .unwrap();
    assert!(large.warning.is_none() && large.raw.contains(&marker));
    assert!(
        large
            .nodes
            .iter()
            .any(|node| node.details.contains(&marker))
    );
    let err = capture(
        Session::connect(&target).await.unwrap(),
        "select nonexistent_field",
        Mode::Estimate,
    )
    .await
    .unwrap_err();
    assert_eq!(err.position, Some(7));
    setup.execute(&format!("drop table {t}"), 1).await.unwrap();
    setup.close().await;
}

#[tokio::test]
async fn cancel_explain_analyze() {
    use querymoon_db::explain::{Mode, capture};
    let (config, password) = require_postgres!();
    let session = Session::connect(&ConnectTarget::Postgres { config, password })
        .await
        .unwrap();
    session.prepare_execution().await.unwrap();
    let cancel = session.canceller();
    let plan = capture(session, "select pg_sleep(30)", Mode::Analyze);
    tokio::select! {
        result=plan=>assert!(result.unwrap_err().message.contains("cancel")),
        ()=async{
            for _ in 0..30{
                tokio::time::sleep(Duration::from_millis(100)).await;
                cancel.cancel().await;
            }
        }=>panic!("cancel did not reach Analyze")
    }
}

#[tokio::test]
async fn notices_arrive_before_completion_and_cancellation() {
    let (config, password) = require_postgres!();
    let session = Session::connect(&ConnectTarget::Postgres { config, password })
        .await
        .unwrap();
    let (send, mut messages) = tokio::sync::mpsc::unbounded_channel();
    let sink: querymoon_db::driver::MessageSink =
        std::sync::Arc::new(move |level, text| send.send((level, text)).unwrap());
    session
        .execute_reporting(
            "do $$ begin raise notice 'first' using detail = 'objects', hint = 'check'; raise warning 'second'; end $$",
            1,
            CellValues::Clipped,
            Some(sink.clone()),
        )
        .await
        .unwrap();
    assert_eq!(
        messages.try_recv().unwrap(),
        (
            "NOTICE".into(),
            "first\nDETAIL: objects\nHINT: check".into()
        )
    );
    assert_eq!(
        messages.try_recv().unwrap(),
        ("WARNING".into(), "second".into())
    );
    let run=session.execute_reporting("do $$ begin raise notice 'starting'; perform pg_sleep(20); raise notice 'finished'; end $$",1,CellValues::Clipped,Some(sink));
    let cancel = async {
        let first = tokio::time::timeout(Duration::from_secs(5), messages.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first, ("NOTICE".into(), "starting".into()));
        session.canceller().cancel().await
    };
    let (result, _) = tokio::join!(run, cancel);
    assert!(result.is_err());
    assert!(messages.try_recv().is_err());
    session.close().await;
}
