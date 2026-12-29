//! Integration tests against real MySQL and MariaDB servers, started in
//! containers (`querymoon-testdb`). Each test runs against both.

use querymoon_db::config::{MysqlConfig, PasswordSource, SslMode};
use querymoon_db::driver::{
    Asking, CellValues, Column, ColumnKind, ConnectTarget, Constraint, ConstraintKind, Credentials,
    DdlObject, ForeignKeyTarget, Index, LOST_TRANSACTION, MAX_CELL_CHARS, MAX_MODIFYING_ROWS,
    Outcome, Page, Relation, RelationKind, ResultColumn, Routine, RoutineKind, Sequence, Session,
    Severity, TokenSource, TransactionState, Trigger, test_connection,
};
use querymoon_db::split::Dialect;
use std::time::{Duration, Instant};

/// A server to test against.
struct Server {
    config: MysqlConfig,
    password: Credentials,
    mariadb: bool,
}

impl Server {
    fn target(&self) -> ConnectTarget {
        ConnectTarget::Mysql {
            config: self.config.clone(),
            password: self.password.clone(),
        }
    }

    async fn connect(&self) -> Session {
        Session::connect(&self.target()).await.unwrap()
    }

    /// A session with a fresh database `<prefix>_<pid>` as its default.
    async fn with_database(&self, prefix: &str) -> (Session, String) {
        let database = format!("{prefix}_{}", std::process::id());
        let setup = self.connect().await;
        setup
            .execute(&format!("drop database if exists {database}"), 1)
            .await
            .unwrap();
        setup
            .execute(&format!("create database {database}"), 1)
            .await
            .unwrap();
        setup.close().await;
        let mut config = self.config.clone();
        config.database = Some(database.clone());
        let session = Session::connect(&ConnectTarget::Mysql {
            config,
            password: self.password.clone(),
        })
        .await
        .unwrap();
        (session, database)
    }

    async fn drop_database(&self, session: Session, database: &str) {
        session
            .execute(&format!("drop database {database}"), 1)
            .await
            .unwrap();
        session.close().await;
    }
}

fn server(server: querymoon_testdb::Server, mariadb: bool) -> Server {
    Server {
        config: MysqlConfig {
            host: server.host,
            port: server.port,
            database: None,
            user: server.user.into(),
            ssl_mode: SslMode::Prefer,
            password: PasswordSource::Keyring,
        },
        password: Some(server.password.to_owned()).into(),
        mariadb,
    }
}

/// Both servers; none when server tests are skipped.
fn servers() -> Vec<Server> {
    // Started at the same time.
    let mariadb = std::thread::spawn(querymoon_testdb::mariadb);
    let mysql = querymoon_testdb::mysql().map(|s| server(s, false));
    let mariadb = mariadb.join().unwrap().map(|s| server(s, true));
    mysql.into_iter().chain(mariadb).collect()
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

/// A query returning the numbers `0..10^digits` (cross joined digits).
fn numbers(digits: u32) -> String {
    let digit = "(select 0 d union all select 1 union all select 2 union all select 3 \
                 union all select 4 union all select 5 union all select 6 union all select 7 \
                 union all select 8 union all select 9)";
    let tables: Vec<String> = (0..digits).map(|i| format!("{digit} t{i}")).collect();
    let value: Vec<String> = (0..digits)
        .map(|i| format!("t{i}.d * {}", 10u64.pow(i)))
        .collect();
    format!(
        "select {} as n from {}",
        value.join(" + "),
        tables.join(" cross join ")
    )
}

#[tokio::test]
async fn reads_metadata() {
    for server in servers() {
        let (session, db) = server.with_database("qm_meta").await;
        for sql in [
            "create table users (id bigint primary key, name varchar(50) not null, note text)",
            "create view active as select id from users",
        ] {
            session.execute(sql, 10).await.unwrap();
        }
        let version = session.server_version().await.unwrap();
        let expected = if server.mariadb { "MariaDB " } else { "MySQL " };
        assert!(version.starts_with(expected), "{version}");
        assert_eq!(session.dialect(), Dialect::Mysql);
        assert_eq!(session.databases().await.unwrap(), None);
        let schemas = session.schemas().await.unwrap();
        assert!(schemas.contains(&db), "{schemas:?}");
        for system in ["mysql", "information_schema", "performance_schema", "sys"] {
            assert!(!schemas.iter().any(|s| s == system), "{schemas:?}");
        }
        assert_eq!(
            session.relations(&db).await.unwrap(),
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
        // MariaDB still shows display widths.
        let bigint = if server.mariadb {
            "bigint(20)"
        } else {
            "bigint"
        };
        assert_eq!(
            session.columns(&db, "users").await.unwrap(),
            vec![
                Column {
                    name: "id".into(),
                    data_type: bigint.into(),
                    nullable: false,
                    primary_key: true,
                    foreign_key: false,
                },
                Column {
                    name: "name".into(),
                    data_type: "varchar(50)".into(),
                    nullable: false,
                    primary_key: false,
                    foreign_key: false,
                },
                Column {
                    name: "note".into(),
                    data_type: "text".into(),
                    nullable: true,
                    primary_key: false,
                    foreign_key: false,
                },
            ]
        );
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn reads_indexes() {
    for server in servers() {
        let (session, db) = server.with_database("qm_idx").await;
        for sql in [
            "create table users (id bigint primary key, name varchar(50) not null, \
             note varchar(200), body text, constraint users_name_key unique (name))",
            "create index users_note_id on users (note(10), id)",
            "create fulltext index users_body on users (body)",
            "create view active as select id from users",
        ] {
            session.execute(sql, 10).await.unwrap();
        }
        if !server.mariadb {
            session
                .execute("create index users_lower on users ((lower(name)))", 10)
                .await
                .unwrap();
        }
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
        let mut expected = vec![
            Index {
                unique: true,
                primary_key: true,
                constraint: true,
                ..index("PRIMARY", &["id"])
            },
            Index {
                method: Some("fulltext".into()),
                ..index("users_body", &["body"])
            },
        ];
        if !server.mariadb {
            expected.push(index("users_lower", &["(lower(`name`))"]));
        }
        expected.extend([
            Index {
                unique: true,
                constraint: true,
                ..index("users_name_key", &["name"])
            },
            index("users_note_id", &["note(10)", "id"]),
        ]);
        assert_eq!(session.indexes(&db, "users").await.unwrap(), expected);
        assert_eq!(session.indexes(&db, "active").await.unwrap(), vec![]);
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn reads_routines_sequences_and_triggers() {
    for server in servers() {
        let (session, db) = server.with_database("qm_obj").await;
        for sql in [
            "create table users (id int primary key, name varchar(10))",
            "create function greet(who varchar(10)) returns varchar(20) deterministic no sql \
             return concat('hi ', who)",
            "create procedure reset(in keep varchar(5), out done varchar(5)) begin set done = keep; end",
            "create trigger users_stamp before insert on users \
             for each row set new.name = lower(new.name)",
            "create trigger users_check after update on users for each row begin end",
        ] {
            session.execute(sql, 10).await.unwrap();
        }
        if server.mariadb {
            // An Oracle-mode package is neither a function nor a procedure.
            for sql in [
                "create sequence tickets",
                "set sql_mode = 'ORACLE'",
                "create package pkg as function f return int; end",
                "set sql_mode = default",
            ] {
                session.execute(sql, 10).await.unwrap();
            }
        }
        assert_eq!(
            session.routines(&db).await.unwrap(),
            vec![
                Routine {
                    name: "greet".into(),
                    kind: RoutineKind::Function,
                    arguments: "who varchar(10)".into(),
                    result: Some("varchar(20)".into()),
                },
                Routine {
                    name: "reset".into(),
                    kind: RoutineKind::Procedure,
                    arguments: "IN keep varchar(5), OUT done varchar(5)".into(),
                    result: None,
                },
            ],
            "mariadb: {}",
            server.mariadb
        );
        let sequences = session.sequences(&db).await.unwrap();
        if server.mariadb {
            assert_eq!(
                sequences,
                vec![Sequence {
                    name: "tickets".into(),
                    data_type: None,
                }]
            );
        } else {
            assert_eq!(sequences, vec![]);
        }
        // A MariaDB sequence is not a table.
        let relations = session.relations(&db).await.unwrap();
        assert_eq!(
            relations
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["users"]
        );
        // Nor in the catalog (completion, hover, tree search).
        let catalog = session.catalog().await.unwrap();
        let schema = catalog.schema(&db).unwrap();
        assert_eq!(
            schema
                .relations
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["users"]
        );
        let trigger = |name: &str, timing: &str, event: &str| Trigger {
            name: name.into(),
            timing: timing.into(),
            events: vec![event.into()],
            statement: false,
            enabled: true,
        };
        assert_eq!(
            session.triggers(&db, "users").await.unwrap(),
            vec![
                trigger("users_check", "after", "update"),
                trigger("users_stamp", "before", "insert"),
            ]
        );
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn reads_constraints() {
    for server in servers() {
        let (session, db) = server.with_database("qm_con").await;
        let other = format!("{db}_other");
        for sql in [
            format!("drop database if exists {other}"),
            format!("create database {other}"),
            format!("create table {other}.customers (id int primary key)"),
            "create table products (region int, sku varchar(20), primary key (region, sku))".into(),
            format!(
                "create table orders (id int primary key, customer_id int not null, \
                 region int, sku varchar(20), price int, code varchar(10), \
                 constraint orders_code_key unique (code), \
                 constraint orders_price_check check (price > 0), \
                 constraint orders_customer foreign key (customer_id) \
                   references {other}.customers (id) on delete cascade, \
                 constraint orders_product foreign key (region, sku) \
                   references products (region, sku) on update set null)"
            ),
            "create view v as select 1 as x".into(),
        ] {
            session.execute(&sql, 10).await.unwrap();
        }
        let foreign: Vec<_> = session
            .columns(&db, "orders")
            .await
            .unwrap()
            .into_iter()
            .filter(|c| c.foreign_key)
            .map(|c| c.name)
            .collect();
        assert_eq!(foreign, ["customer_id", "region", "sku"]);
        let strings = |v: &[&str]| v.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>();
        let constraint = |name: &str, kind, columns: &[&str]| Constraint {
            name: Some(name.into()),
            kind,
            columns: strings(columns),
            references: None,
            definition: None,
        };
        let constraints = session.constraints(&db, "orders").await.unwrap();
        let check = constraints
            .iter()
            .find(|c| c.kind == ConstraintKind::Check)
            .and_then(|c| c.definition.clone())
            .unwrap_or_default();
        assert!(check.contains("`price` > 0"), "{check}");
        assert_eq!(
            constraints,
            vec![
                constraint("PRIMARY", ConstraintKind::PrimaryKey, &["id"]),
                Constraint {
                    references: Some(ForeignKeyTarget {
                        schema: Some(other.clone()),
                        table: "customers".into(),
                        columns: strings(&["id"]),
                        on_delete: Some("cascade".into()),
                        on_update: None,
                    }),
                    ..constraint(
                        "orders_customer",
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
                        "orders_product",
                        ConstraintKind::ForeignKey,
                        &["region", "sku"]
                    )
                },
                constraint("orders_code_key", ConstraintKind::Unique, &["code"]),
                Constraint {
                    definition: Some(check),
                    ..constraint("orders_price_check", ConstraintKind::Check, &[])
                },
            ]
        );
        assert_eq!(session.constraints(&db, "v").await.unwrap(), vec![]);
        session.execute("drop table orders", 1).await.unwrap();
        session
            .execute(&format!("drop database {other}"), 1)
            .await
            .unwrap();
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn unique_and_foreign_key_may_share_a_name() {
    for server in servers() {
        let (session, db) = server.with_database("qm_shared").await;
        for sql in [
            "create table p (id int primary key)",
            "create table c (pid int, constraint k unique (pid), \
             constraint k foreign key (pid) references p (id))",
        ] {
            session.execute(sql, 10).await.unwrap();
        }
        let constraints = session.constraints(&db, "c").await.unwrap();
        let summary: Vec<_> = constraints
            .iter()
            .map(|c| {
                (
                    c.kind,
                    c.columns.clone(),
                    c.references.as_ref().map(|r| r.table.clone()),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    ConstraintKind::ForeignKey,
                    vec!["pid".to_owned()],
                    Some("p".to_owned())
                ),
                (ConstraintKind::Unique, vec!["pid".to_owned()], None),
            ]
        );
        session.execute("drop table c", 1).await.unwrap();
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn passwords_and_databases_when_connecting() {
    for server in servers() {
        let version = test_connection(&server.target()).await.unwrap();
        assert!(
            version.starts_with("MySQL ") || version.starts_with("MariaDB "),
            "{version}"
        );
        let wrong = ConnectTarget::Mysql {
            config: server.config.clone(),
            password: Some("definitely-wrong".to_owned()).into(),
        };
        let err = test_connection(&wrong).await.unwrap_err();
        assert!(err.message.contains("Access denied"), "{err}");
        assert!(err.auth_failed, "a rejected password is an auth failure");
        let missing = ConnectTarget::Mysql {
            config: server.config.clone(),
            password: None.into(),
        };
        assert!(test_connection(&missing).await.unwrap_err().auth_failed);
        let mut config = server.config.clone();
        config.database = Some("querymoon_no_such_database".into());
        let err = test_connection(&ConnectTarget::Mysql {
            config,
            password: server.password.clone(),
        })
        .await
        .unwrap_err();
        assert!(!err.auth_failed, "{err}");
        assert!(err.message.contains("Unknown database"), "{err}");
        // TLS: MySQL 8 offers it, MariaDB 10.11 does not unless configured;
        // `prefer` takes either, `require` refuses a server without.
        let mut config = server.config.clone();
        config.ssl_mode = SslMode::Disable;
        test_connection(&ConnectTarget::Mysql {
            config: config.clone(),
            password: server.password.clone(),
        })
        .await
        .unwrap();
        config.ssl_mode = SslMode::Require;
        let required = test_connection(&ConnectTarget::Mysql {
            config,
            password: server.password.clone(),
        })
        .await;
        match required {
            Ok(_) => {}
            Err(err) if server.mariadb => assert!(err.message.contains("TLS"), "{err}"),
            Err(err) => panic!("MySQL 8 offers TLS: {err}"),
        }
    }
}

#[tokio::test]
async fn selects_values_as_text() {
    for server in servers() {
        let session = server.connect().await;
        let json = if server.mariadb {
            "'{\"a\": [1]}'"
        } else {
            "cast('{\"a\": [1]}' as json)"
        };
        let (columns, page) = rows(
            session
                .execute(
                    &format!(
                        "select 1 as i, cast(5 as unsigned) as u, 12345678901234567890.5 as big, \
                         {json} as doc, x'0aff' as bin, \
                         timestamp '2026-01-02 03:04:05' as ts, 'text' as t, null as nothing"
                    ),
                    10,
                )
                .await
                .unwrap(),
        );
        let described: Vec<(&str, &str, ColumnKind)> = columns
            .iter()
            .map(|c| (c.name.as_str(), c.data_type.as_str(), c.kind))
            .collect();
        let doc = if server.mariadb {
            ("doc", "varchar", ColumnKind::Text)
        } else {
            ("doc", "json", ColumnKind::Json)
        };
        let (i, _, _) = described[0];
        assert_eq!(i, "i");
        assert_eq!(described[0].2, ColumnKind::Number);
        assert!(described[1].1.ends_with("int unsigned"), "{described:?}");
        assert_eq!(described[1].2, ColumnKind::Number);
        assert_eq!(described[2], ("big", "decimal", ColumnKind::Number));
        assert_eq!(described[3], doc);
        assert_eq!(described[4], ("bin", "varbinary", ColumnKind::Binary));
        assert_eq!(described[5], ("ts", "datetime", ColumnKind::Temporal));
        assert_eq!(described[6], ("t", "varchar", ColumnKind::Text));
        assert_eq!(described[7].0, "nothing");
        assert_eq!(
            cells(&page.rows[0]),
            [
                Some("1"),
                Some("5"),
                Some("12345678901234567890.5"),
                Some("{\"a\": [1]}"),
                Some("\\x0aff"),
                Some("2026-01-02 03:04:05"),
                Some("text"),
                None,
            ]
        );
        assert!(!page.more);
        session.close().await;
    }
}

#[tokio::test]
async fn statements_without_results_and_transactions() {
    for server in servers() {
        let (session, db) = server.with_database("qm_exec").await;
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
        session.execute("begin", 10).await.unwrap();
        session.execute("delete from t", 10).await.unwrap();
        session.execute("rollback", 10).await.unwrap();
        let (_, page) = rows(session.execute("select count(*) from t", 10).await.unwrap());
        assert_eq!(cells(&page.rows[0]), [Some("3")]);
        // A procedure's result set, and statements MySQL cannot prepare.
        session
            .execute(
                "create procedure p() begin select x from t order by x; end",
                10,
            )
            .await
            .unwrap();
        let (_, page) = rows(session.execute("call p()", 10).await.unwrap());
        assert_eq!(page.rows.len(), 3);
        // Sorting wraps the statement (see the app's `sorted_sql`).
        let (_, page) = rows(
            session
                .execute(
                    "select * from (\nselect x from t # trailing comment\n) \
                     as querymoon_sorted order by 1 desc",
                    10,
                )
                .await
                .unwrap(),
        );
        assert_eq!(cells(&page.rows[0]), [Some("3")]);
        // Export's read-only guard (the app's `read_only_guard`).
        let export = server.connect().await;
        export
            .execute("set session transaction read only", 1)
            .await
            .unwrap();
        let refused = export
            .execute(&format!("insert into {db}.t values (4)"), 1)
            .await
            .unwrap_err();
        assert!(refused.message.contains("READ ONLY"), "{refused}");
        export.close().await;
        session.execute("use mysql", 10).await.unwrap();
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn pages_through_large_results() {
    for server in servers() {
        let session = server.connect().await;
        let sql = format!(
            "select n + 1 from ({}) x where n < 1200 order by n",
            numbers(4)
        );
        let (_, first) = rows(session.execute(&sql, 500).await.unwrap());
        assert_eq!(first.rows.len(), 500);
        assert!(first.more);
        // Metadata uses its own connection, so it works while the result is open.
        assert!(session.schemas().await.is_ok());
        let second = session.fetch(500).await.unwrap();
        assert_eq!(cells(&second.rows[0]), [Some("501")]);
        let third = session.fetch(500).await.unwrap();
        assert_eq!(third.rows.len(), 200);
        assert!(!third.more);
        assert!(session.fetch(500).await.is_err());
        // Later pages follow the choice of values made at execution.
        let (_, first) = rows(
            session
                .execute_with(
                    "select repeat('y', 12000) union all select repeat('y', 12000) \
                     union all select repeat('y', 12000)",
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
}

#[tokio::test]
async fn long_values_are_clipped_for_the_grid_and_full_on_request() {
    for server in servers() {
        let session = server.connect().await;
        let sql = "select repeat('x', 20000), unhex(repeat('ab', 8000))";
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
        let full = format!("\\x{}", "ab".repeat(8000));
        assert_eq!(page.rows[0][1].as_deref(), Some(full.as_str()));
        session.close().await;
    }
}

#[tokio::test]
async fn data_modifying_statements_run_to_completion() {
    // Only MariaDB returns rows from `INSERT ... RETURNING`.
    for server in servers().into_iter().filter(|s| s.mariadb) {
        let (session, db) = server.with_database("qm_dml").await;
        session.execute("create table t (n int)", 10).await.unwrap();
        let total = MAX_MODIFYING_ROWS + 5;
        let (_, page) = rows(
            session
                .execute(
                    &format!(
                        "insert into t select n + 1 from ({}) x where n < {total} returning n",
                        numbers(5)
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
        // Visible to another connection, so committed.
        let other = server.connect().await;
        let (_, count) = rows(
            other
                .execute(&format!("select count(*) from {db}.t"), 10)
                .await
                .unwrap(),
        );
        assert_eq!(cells(&count.rows[0]), [Some(total.to_string().as_str())]);
        other.close().await;
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn running_a_statement_or_closing_ends_a_huge_open_result() {
    for server in servers() {
        let session = server.connect().await;
        session.close_result().await; // Nothing executed yet: no-op.
        // Far more rows than are ever read: closing must not read them all.
        let huge = numbers(8);
        let (_, page) = rows(session.execute(&huge, 100).await.unwrap());
        assert!(page.more);
        let next = tokio::time::timeout(Duration::from_secs(20), session.execute("select 2", 10))
            .await
            .expect("closing the open result is quick")
            .unwrap();
        assert_eq!(cells(&rows(next).1.rows[0]), [Some("2")]);
        assert!(session.fetch(10).await.is_err());

        let (_, page) = rows(session.execute(&huge, 100).await.unwrap());
        assert!(page.more);
        tokio::time::timeout(Duration::from_secs(20), session.close_result())
            .await
            .expect("closing is quick");
        assert!(session.fetch(10).await.is_err());
        // A result read almost to its end closes cleanly too, and the kill
        // does not hit the next statement.
        let (_, page) = rows(session.execute(&numbers(1), 9).await.unwrap());
        assert!(page.more);
        for _ in 0..3 {
            let (_, page) = rows(session.execute("select 1", 1).await.unwrap());
            assert_eq!(cells(&page.rows[0]), [Some("1")]);
        }
        session.close().await;
    }
}

#[tokio::test]
async fn errors_point_at_the_position() {
    for server in servers() {
        let session = server.connect().await;
        let sql = "select 'ä' from where 1";
        let err = session.execute(sql, 10).await.unwrap_err();
        assert!(err.message.contains("SQL syntax"), "{err}");
        assert_eq!(err.position, sql.find("where"));
        let err = session
            .execute("select * from no_such_db.t", 10)
            .await
            .unwrap_err();
        assert!(err.position.is_none());
        // The session still works.
        assert!(session.execute("select 1", 10).await.is_ok());
        session.close().await;
    }
}

#[tokio::test]
async fn cancels_a_running_statement() {
    for server in servers() {
        let session = std::sync::Arc::new(server.connect().await);
        session.canceller().cancel().await; // Nothing executed yet: no-op.
        session.execute("select 1", 1).await.unwrap();
        let canceller = session.canceller();
        let running = {
            let session = std::sync::Arc::clone(&session);
            tokio::spawn(async move {
                session
                    .execute(&format!("select count(*) from ({}) x", numbers(9)), 10)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = Instant::now();
        canceller.cancel().await;
        let err = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("cancelled in time")
            .unwrap()
            .unwrap_err();
        assert!(err.message.contains("interrupted"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(session.execute("select 1", 1).await.is_ok());
    }
}

#[tokio::test]
async fn checks_statements_without_running_them() {
    for server in servers() {
        let (session, db) = server.with_database("qm_check").await;
        session.execute("create table t (x int)", 1).await.unwrap();
        assert_eq!(session.check("select x from t").await.unwrap(), None);
        let problem = session.check("select x from nope").await.unwrap().unwrap();
        assert_eq!(problem.severity, Severity::Warning);
        assert!(
            problem.message.contains("doesn't exist"),
            "{}",
            problem.message
        );
        // Nothing runs.
        let started = Instant::now();
        assert_eq!(session.check("select sleep(30)").await.unwrap(), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        let sql = "select 'ä' from where 1";
        let problem = session.check(sql).await.unwrap().unwrap();
        assert_eq!(problem.severity, Severity::Error);
        assert_eq!(problem.position, sql.find("where"));
        // Statements that cannot be prepared are not checked.
        assert_eq!(session.check("lock tables t read").await.unwrap(), None);
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn loads_the_catalog() {
    for server in servers() {
        let (session, db) = server.with_database("qm_cat").await;
        for sql in [
            "create table users (id bigint primary key, name varchar(50) not null \
             default 'x' comment 'Full name', note varchar(20)) comment 'People'",
            "create view names as select name from users",
            "create function twice(n int) returns int deterministic return n * 2",
        ] {
            session.execute(sql, 1).await.unwrap();
        }
        let catalog = session.catalog().await.unwrap();
        assert_eq!(catalog.search_path, std::slice::from_ref(&db));
        let (_, users) = catalog.relation(None, "users").unwrap();
        assert_eq!(users.comment.as_deref(), Some("People"));
        let names: Vec<&str> = users.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["id", "name", "note"]);
        let name = &users.columns[1];
        assert_eq!(name.data_type, "varchar(50)");
        assert!(!name.nullable);
        assert!(name.default.as_deref().is_some_and(|d| d.contains('x')));
        assert_eq!(name.comment.as_deref(), Some("Full name"));
        assert!(users.columns[0].primary_key);
        assert!(users.columns[2].nullable);
        let (_, view) = catalog.relation(Some(&db), "names").unwrap();
        assert_eq!(view.kind, RelationKind::View);
        assert_eq!(view.comment, None);
        assert_eq!(view.columns.len(), 1);
        let twice = catalog
            .functions
            .iter()
            .find(|f| f.name == "twice" && f.schema == db)
            .unwrap();
        assert!(twice.arguments.starts_with("n int"), "{twice:?}");
        assert!(twice.result.starts_with("int"), "{twice:?}");
        assert!(
            catalog
                .functions
                .iter()
                .any(|f| f.name == "concat" && f.schema.is_empty())
        );
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn default_database_applies_to_running_checking_and_the_catalog() {
    for server in servers() {
        let (setup, db) = server.with_database("qm_default").await;
        setup
            .execute("create table only_here (x int)", 1)
            .await
            .unwrap();
        let session = server.connect().await;
        assert!(session.execute("select x from only_here", 1).await.is_err());
        assert_eq!(
            session.catalog().await.unwrap().search_path,
            Vec::<String>::new()
        );
        session.set_default_schema(Some(db.clone())).await.unwrap();
        assert!(session.execute("select x from only_here", 1).await.is_ok());
        assert_eq!(
            session.check("select x from only_here").await.unwrap(),
            None
        );
        assert_eq!(
            session.catalog().await.unwrap().search_path,
            std::slice::from_ref(&db)
        );
        // The user's own USE wins on the execution connection...
        let Session::Mysql(mysql) = &session else {
            unreachable!()
        };
        assert_eq!(mysql.execution_database().as_ref(), Some(&db));
        session.execute("use mysql", 1).await.unwrap();
        assert_eq!(mysql.execution_database().as_deref(), Some("mysql"));
        assert!(session.execute("select x from only_here", 1).await.is_err());
        assert_eq!(mysql.execution_database().as_deref(), Some("mysql"));
        // ...until the default is set again (or the connection is reopened).
        session.set_default_schema(Some(db.clone())).await.unwrap();
        assert!(session.execute("select x from only_here", 1).await.is_ok());
        assert_eq!(mysql.execution_database().as_ref(), Some(&db));
        session.execute("/*! SELECT USER() */", 1).await.unwrap();
        assert_eq!(mysql.execution_database().as_ref(), Some(&db));
        session.execute("/*! USE mysql */", 1).await.unwrap();
        assert_eq!(mysql.execution_database(), None);
        // Clearing it: the metadata connection has no database anymore.
        session.set_default_schema(None).await.unwrap();
        assert!(
            session
                .check("select x from only_here")
                .await
                .unwrap()
                .is_some()
        );
        session.close().await;
        server.drop_database(setup, &db).await;
    }
}

#[tokio::test]
async fn history_forgets_the_dropped_execution_database() {
    for server in servers() {
        let (session, db) = server.with_database("qm_history_drop").await;
        let Session::Mysql(mysql) = &session else {
            unreachable!()
        };
        session.execute("select database()", 1).await.unwrap();
        assert_eq!(mysql.execution_database().as_ref(), Some(&db));
        session
            .execute(&format!("drop schema if exists `{db}`"), 1)
            .await
            .unwrap();
        let (_, page) = rows(session.execute("select database()", 1).await.unwrap());
        assert_eq!(page.rows[0][0], None);
        assert_eq!(mysql.execution_database(), None);
        session.close().await;
    }
}

#[tokio::test]
async fn a_default_database_that_failed_to_apply_is_tried_again() {
    for server in servers() {
        let (setup, db) = server.with_database("qm_default_retry").await;
        let other = format!("{db}_b");
        let session = server.connect().await;
        let database = async || {
            let (_, page) = rows(session.execute("select database()", 1).await.unwrap());
            page.rows[0][0].clone()
        };
        assert_eq!(database().await, None);
        setup
            .execute(&format!("create database {other}"), 1)
            .await
            .unwrap();
        session
            .set_default_schema(Some(other.clone()))
            .await
            .unwrap();
        // Gone before the execution connection switched to it: `USE` fails...
        setup
            .execute(&format!("drop database {other}"), 1)
            .await
            .unwrap();
        assert!(session.execute("select 1", 1).await.is_err());
        // ...and is tried again before the next statement.
        setup
            .execute(&format!("create database {other}"), 1)
            .await
            .unwrap();
        assert_eq!(database().await, Some(other.clone()));
        setup
            .execute(&format!("drop database {other}"), 1)
            .await
            .unwrap();
        session.close().await;
        server.drop_database(setup, &db).await;
    }
}

#[tokio::test]
async fn transaction_state_comes_from_the_server() {
    for server in servers() {
        let (session, db) = server.with_database("qm_tx").await;
        // Before anything ran there is no execution connection, so no transaction.
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle
        );
        session
            .execute("create table t (x int primary key)", 10)
            .await
            .unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle
        );
        session.commit().await.unwrap();
        session.rollback().await.unwrap();
        session.begin().await.unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active
        );
        session
            .execute("insert into t values (1)", 10)
            .await
            .unwrap();
        // An error does not end (or fail) a MySQL transaction.
        assert!(
            session
                .execute("insert into t values (1)", 10)
                .await
                .is_err()
        );
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active
        );
        session.commit().await.unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle
        );
        // Opened by the SQL itself, rolled back.
        session.execute("start transaction", 10).await.unwrap();
        session
            .execute("insert into t values (2)", 10)
            .await
            .unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active
        );
        session.rollback().await.unwrap();
        let (_, page) = rows(session.execute("select count(*) from t", 10).await.unwrap());
        assert_eq!(cells(&page.rows[0]), [Some("1")]);
        // DDL commits implicitly: the server says so.
        session.begin().await.unwrap();
        session.execute("create table u (y int)", 10).await.unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle
        );
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn closing_an_open_result_keeps_the_transaction() {
    for server in servers() {
        let (session, db) = server.with_database("qm_tx_open").await;
        let big = numbers(5);
        session.execute("create table t (x int)", 10).await.unwrap();
        session.begin().await.unwrap();
        session
            .execute("insert into t values (1)", 10)
            .await
            .unwrap();
        let (_, page) = rows(session.execute(&big, 10).await.unwrap());
        assert!(page.more);
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active,
            "known while the result is open"
        );
        // The next statement kills the open query; the transaction survives.
        session
            .execute("insert into t values (2)", 10)
            .await
            .unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active
        );
        // Commit closes an open result first.
        rows(session.execute(&big, 10).await.unwrap());
        session.commit().await.unwrap();
        let (_, page) = rows(session.execute("select count(*) from t", 10).await.unwrap());
        assert_eq!(cells(&page.rows[0]), [Some("2")]);
        rows(session.execute(&big, 10).await.unwrap());
        session.close_result().await;
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle
        );
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn columns_know_their_table_column() {
    use querymoon_db::driver::SourceColumn;
    for server in servers() {
        let (session, db) = server.with_database("qm_origin").await;
        session
            .execute("create table items (id int primary key, name text)", 1)
            .await
            .unwrap();
        let source = |table: &str, column: &str| {
            Some(SourceColumn {
                schema: db.clone(),
                table: table.into(),
                column: column.into(),
            })
        };
        let (columns, _) = rows(
            session
                .execute("select i.id, name as label, 1 as one from items i", 10)
                .await
                .unwrap(),
        );
        let origins: Vec<_> = columns.iter().map(|c| c.origin.clone()).collect();
        assert_eq!(
            session.source_columns(&origins).await.unwrap(),
            [source("items", "id"), source("items", "name"), None],
            "mariadb: {}",
            server.mariadb
        );
        // Matched rows count, also when no value changed.
        session
            .execute("insert into items values (1, 'a'), (2, 'b')", 1)
            .await
            .unwrap();
        for (sql, matched) in [
            ("update items set name = 'a' where id = 1", 1),
            ("update items set name = 'c' where id = 1", 1),
            ("update items set name = 'c'", 2),
            ("update items set name = 'x' where id = 3", 0),
        ] {
            assert_eq!(
                session
                    .execute_update(sql, session.exec_generation())
                    .await
                    .unwrap(),
                matched,
                "{sql}"
            );
        }
        assert!(
            session
                .execute_update("update nope set a = 1", session.exec_generation())
                .await
                .is_err()
        );
        server.drop_database(session, &db).await;
    }
}

/// The connection id of the session's execution connection.
async fn connection_id(session: &Session) -> String {
    let (_, page) = rows(session.execute("select connection_id()", 1).await.unwrap());
    page.rows[0][0].clone().unwrap()
}

/// Kills the execution connection of `session` from `other`.
async fn kill_execution(session: &Session, other: &Session) {
    let id = connection_id(session).await;
    other.execute(&format!("kill {id}"), 1).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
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
    session.rollback().await.unwrap();
    assert_eq!(
        session.transaction_state().await.unwrap(),
        TransactionState::Idle
    );
    session.execute("select 1", 1).await.unwrap();
}

#[tokio::test]
async fn a_transaction_lost_with_its_connection_stays_lost_until_rolled_back() {
    for server in servers() {
        let (session, db) = server.with_database("qm_lost_tx").await;
        let other = server.connect().await;
        session
            .execute("create table t (id int primary key, v text)", 1)
            .await
            .unwrap();
        let count = async || {
            let (_, page) = rows(
                other
                    .execute(&format!("select count(*) from {db}.t"), 1)
                    .await
                    .unwrap(),
            );
            page.rows[0][0].clone().unwrap()
        };

        // Commit after the loss fails and says why; nothing was stored.
        session.begin().await.unwrap();
        session
            .execute("insert into t values (1, 'a')", 1)
            .await
            .unwrap();
        kill_execution(&session, &other).await;
        assert_eq!(session.commit().await.unwrap_err().0, LOST_TRANSACTION);
        assert_lost(&session).await;
        assert_eq!(count().await, "0");

        // Opened by SQL; the next statement finds the connection lost.
        session.execute("start transaction", 1).await.unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active
        );
        kill_execution(&session, &other).await;
        let err = session
            .execute("insert into t values (2, 'b')", 1)
            .await
            .unwrap_err();
        assert_eq!(err.message, LOST_TRANSACTION);
        assert_lost(&session).await;
        assert_eq!(count().await, "0");

        // While a statement runs.
        session.begin().await.unwrap();
        let id = connection_id(&session).await;
        let (result, ()) = tokio::join!(session.execute("select sleep(10)", 1), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            other.execute(&format!("kill {id}"), 1).await.unwrap();
        });
        assert_eq!(result.unwrap_err().message, LOST_TRANSACTION);
        assert_lost(&session).await;

        // An edited cell's UPDATE.
        session
            .execute("insert into t values (1, 'a')", 1)
            .await
            .unwrap();
        session.begin().await.unwrap();
        let generation = session.exec_generation();
        kill_execution(&session, &other).await;
        let update = "update t set v = 'b' where id = 1";
        assert!(session.execute_update(update, generation).await.is_err());
        assert_lost(&session).await;

        // Lost without a transaction: it just reconnects.
        kill_execution(&session, &other).await;
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle
        );
        session.execute("select 1", 1).await.unwrap();
        other.close().await;
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn a_transaction_begun_or_ended_by_sql_in_a_run_counts_when_the_connection_is_lost() {
    for server in servers() {
        let (session, db) = server.with_database("qm_lost_run").await;
        let other = server.connect().await;
        session
            .execute("create table t (id int primary key)", 1)
            .await
            .unwrap();
        let count = async || {
            let (_, page) = rows(
                other
                    .execute(&format!("select count(*) from {db}.t"), 1)
                    .await
                    .unwrap(),
            );
            page.rows[0][0].clone().unwrap()
        };
        let killed_during = async |sql: &str| {
            let id = connection_id(&session).await;
            let (result, ()) = tokio::join!(session.execute(sql, 1), async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                other.execute(&format!("kill {id}"), 1).await.unwrap();
            });
            result.unwrap_err().message
        };

        // Auto-commit: `start transaction; insert …; select sleep(…)` in one
        // run (the state is not asked between its statements).
        session.execute("start transaction", 1).await.unwrap();
        session
            .execute("insert into t values (1)", 1)
            .await
            .unwrap();
        assert_eq!(killed_during("select sleep(10)").await, LOST_TRANSACTION);
        assert_lost(&session).await;
        assert_eq!(count().await, "0");

        // Manual: `commit; select sleep(…)` after a begun transaction: the
        // work was committed, so the loss is not a lost transaction.
        session.begin().await.unwrap();
        session
            .execute("insert into t values (2)", 1)
            .await
            .unwrap();
        session.execute("commit", 1).await.unwrap();
        assert_ne!(killed_during("select sleep(10)").await, LOST_TRANSACTION);
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Idle,
            "mariadb: {}",
            server.mariadb
        );
        session.execute("select 1", 1).await.unwrap();
        assert_eq!(count().await, "1");

        other.close().await;
        server.drop_database(session, &db).await;
    }
}

/// Runs each statement of `sql`.
async fn run_script(session: &Session, sql: &str) {
    for statement in querymoon_db::split::split(sql, Dialect::Mysql) {
        let statement = statement.text(sql);
        session
            .execute(statement, 10)
            .await
            .unwrap_or_else(|e| panic!("{statement}: {e:?}"));
    }
}

/// The DDL `SHOW CREATE` prints; indexes and constraints as `ALTER TABLE`.
#[tokio::test]
#[allow(clippy::too_many_lines)] // One scenario over every kind of object.
async fn shows_ddl() {
    for server in servers() {
        let (session, db) = server.with_database("querymoon_ddl").await;
        run_script(
            &session,
            "create table parent (id int primary key, code varchar(10), unique key code (code));
             create table child (id int primary key, parent_id int, n int,
               key by_n (n),
               constraint code foreign key (parent_id) references parent (id),
               constraint positive check (n > 0));
             create trigger child_b before insert on child for each row set new.n = new.n;
             create view v as select id from parent;
             create function twice(x int) returns int deterministic return x * 2;
             create procedure p() begin select 1; select 2; end",
        )
        .await;
        let ddl = |object: DdlObject| {
            let session = &session;
            async move {
                session
                    .ddl(&object)
                    .await
                    .unwrap_or_else(|e| panic!("{object:?}: {e}"))
            }
        };
        let relation = |name: &str| DdlObject::Relation {
            schema: db.clone(),
            name: name.into(),
        };
        let child = ddl(relation("child")).await;
        assert_eq!(child.len(), 2, "{child:?}");
        assert!(child[0].starts_with("CREATE TABLE `child` ("), "{child:?}");
        assert!(child[0].ends_with(';'), "{child:?}");
        assert!(child[1].starts_with("CREATE DEFINER="), "{child:?}");
        assert!(
            child[1]
                .to_lowercase()
                .replace('`', "")
                .contains("trigger child_b before insert on child for each row"),
            "{child:?}"
        );
        let view = ddl(relation("v")).await;
        assert!(view[0].contains(" VIEW `v` AS select"), "{view:?}");
        let routine = |name: &str, routine_kind| DdlObject::Routine {
            schema: db.clone(),
            name: name.into(),
            routine_kind,
            arguments: String::new(),
        };
        let function = ddl(routine("twice", RoutineKind::Function)).await;
        assert!(
            function[0].contains("FUNCTION `twice`(x int)"),
            "{function:?}"
        );
        let procedure = ddl(routine("p", RoutineKind::Procedure)).await;
        assert!(
            procedure[0].ends_with("begin select 1; select 2; end;"),
            "{procedure:?}"
        );
        let part = |relation: &str, name: &str, kind: Option<ConstraintKind>| {
            let (schema, relation, name) = (db.clone(), relation.to_owned(), name.to_owned());
            match kind {
                Some(constraint_kind) => DdlObject::Constraint {
                    schema,
                    relation,
                    name,
                    constraint_kind,
                },
                None => DdlObject::Index {
                    schema,
                    relation,
                    name,
                },
            }
        };
        let alter = format!("ALTER TABLE `{db}`.`child` ADD ");
        assert_eq!(
            ddl(part("child", "by_n", None)).await,
            [format!("{alter}KEY `by_n` (`n`);")]
        );
        assert_eq!(
            ddl(part("child", "PRIMARY", Some(ConstraintKind::PrimaryKey))).await,
            [format!("{alter}PRIMARY KEY (`id`);")]
        );
        assert_eq!(
            ddl(part("child", "code", Some(ConstraintKind::ForeignKey))).await,
            [format!(
                "{alter}CONSTRAINT `code` FOREIGN KEY (`parent_id`) REFERENCES `parent` (`id`);"
            )]
        );
        let check = ddl(part("child", "positive", Some(ConstraintKind::Check))).await;
        assert!(
            check[0].starts_with(&format!("{alter}CONSTRAINT `positive` CHECK (")),
            "{check:?}"
        );
        assert_eq!(
            ddl(part("parent", "code", Some(ConstraintKind::Unique))).await,
            [format!(
                "ALTER TABLE `{db}`.`parent` ADD UNIQUE KEY `code` (`code`);"
            )]
        );
        let trigger = ddl(DdlObject::Trigger {
            schema: db.clone(),
            relation: "child".into(),
            name: "child_b".into(),
        })
        .await;
        assert_eq!(trigger, child[1..]);
        let gone = session.ddl(&relation("gone")).await.unwrap_err();
        assert_eq!(gone.0, "gone no longer exists (refresh the connection)");
        let gone = session
            .ddl(&routine("gone", RoutineKind::Function))
            .await
            .unwrap_err();
        assert_eq!(gone.0, "gone no longer exists (refresh the connection)");

        // The table's DDL recreates it.
        run_script(&session, "drop table child").await;
        for statement in &child {
            run_script(&session, statement).await;
        }
        assert_eq!(ddl(relation("child")).await, child);

        if server.mariadb {
            run_script(&session, "create sequence s start with 5 increment by 2").await;
            let sequence = ddl(DdlObject::Sequence {
                schema: db.clone(),
                name: "s".into(),
            })
            .await;
            assert!(
                sequence[0].starts_with("CREATE SEQUENCE `s` start with 5"),
                "{sequence:?}"
            );
        }
        server.drop_database(session, &db).await;
    }
}

#[tokio::test]
async fn explain_join_and_lookup() {
    use querymoon_db::explain::{Mode, capture};
    for server in servers() {
        let (setup, db) = server.with_database("qm_plan").await;
        setup
            .execute("create table t(id int primary key, v int)", 1)
            .await
            .unwrap();
        setup
            .execute("insert into t values(1,2),(2,1),(3,2)", 1)
            .await
            .unwrap();
        for mode in [Mode::Estimate, Mode::Analyze] {
            for sql in [
                format!("select * from {db}.t a join {db}.t b on a.v=b.id"),
                format!("select * from {db}.t where id=2"),
            ] {
                let p = capture(server.connect().await, &sql, mode).await.unwrap();
                assert!(!p.raw.is_empty() && p.warning.is_none(), "{p:?}");
                if sql.contains("join") {
                    assert!(p.nodes.iter().any(|n| n.parent.is_some()), "{p:?}");
                    assert!(p.nodes.iter().any(|n| n.estimated.is_some()), "{p:?}");
                    if mode == Mode::Analyze {
                        assert!(p.nodes.iter().any(|n| n.actual.is_some()), "{p:?}");
                    }
                }
            }
        }
        let scalar = format!(
            "select replace(cast(v as char), '1', 'a'), insert('abc', 1, 1, 'x'),
                    substring('abc' from 1 for v) from {db}.t"
        );
        let p = capture(server.connect().await, &scalar, Mode::Analyze)
            .await
            .unwrap();
        assert!(p.nodes.iter().any(|n| n.actual.is_some()), "{p:?}");
        let update = format!("update {db}.t set v=42 where id=2");
        let p = capture(server.connect().await, &update, Mode::Estimate)
            .await
            .unwrap();
        assert!(p.warning.is_none(), "{p:?}");
        server.drop_database(setup, &db).await;
    }
}

/// Hands out what the test puts into `next`.
#[derive(Default)]
struct TestTokens {
    known: std::sync::Mutex<Option<String>>,
    next: std::sync::Mutex<String>,
    fetched: std::sync::atomic::AtomicUsize,
}

impl TokenSource for TestTokens {
    fn known(&self) -> Option<String> {
        self.known.lock().unwrap().clone()
    }

    fn fetch(
        &self,
        _: Option<String>,
    ) -> futures_util::future::BoxFuture<'_, Result<String, String>> {
        self.fetched
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let token = self.next.lock().unwrap().clone();
        *self.known.lock().unwrap() = Some(token.clone());
        Box::pin(async move { Ok(token) })
    }

    fn forget(&self, _: &str) {
        *self.known.lock().unwrap() = None;
    }
}

#[tokio::test]
async fn expired_tokens_are_replaced_for_every_later_connection() {
    for server in servers() {
        let admin = server.connect().await;
        let user = format!("qm_token_{}", std::process::id());
        let run = async |sql: String| admin.execute(&sql, 1).await.map(drop).unwrap();
        run(format!("create user {user} identified by 't0'")).await;
        let tokens = std::sync::Arc::new(TestTokens::default());
        // The server and the source move on to another token.
        let expire = async |token: &str| {
            run(format!("alter user {user} identified by '{token}'")).await;
            token.clone_into(&mut tokens.next.lock().unwrap());
        };
        let fetched = || tokens.fetched.load(std::sync::atomic::Ordering::SeqCst);

        let mut config = server.config.clone();
        config.user.clone_from(&user);
        let target = ConnectTarget::Mysql {
            config,
            password: Credentials::Tokens(tokens.clone()),
        };
        expire("t1").await;
        let err = Session::connect_as(&target, Asking::Never)
            .await
            .err()
            .unwrap();
        assert!(err.login_rejected && !err.auth_failed, "{err}");
        assert_eq!(fetched(), 0);
        let session = std::sync::Arc::new(Session::connect(&target).await.unwrap());
        assert_eq!(fetched(), 1);

        // The execution connection.
        expire("t2").await;
        session.prepare_execution().await.unwrap();
        assert_eq!(fetched(), 2);

        // Cancelling: refused until the token is renewed.
        expire("t3").await;
        let canceller = session.canceller();
        let running = {
            let session = std::sync::Arc::clone(&session);
            tokio::spawn(async move {
                session
                    .execute(&format!("select count(*) from ({}) x", numbers(9)), 10)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!canceller.cancel().await);
        assert_eq!(fetched(), 2);
        canceller.renew_token().await.unwrap();
        assert_eq!(fetched(), 3);
        assert!(canceller.cancel().await);
        let result = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("cancelled in time")
            .unwrap();
        assert!(result.unwrap_err().message.contains("interrupted"));

        // Closing an open result for the next statement.
        let many = format!("select * from ({}) x", numbers(6));
        assert!(rows(session.execute(&many, 1).await.unwrap()).1.more);
        expire("t4").await;
        session.execute("select 1", 1).await.unwrap();
        assert_eq!(fetched(), 4);
        // For background work the token is only dropped.
        assert!(rows(session.execute(&many, 1).await.unwrap()).1.more);
        expire("t5").await;
        session.close_result().await;
        assert_eq!((fetched(), tokens.known()), (4, None));

        // A reconnected metadata connection.
        session.set_default_schema(None).await.unwrap();
        assert_eq!(fetched(), 5);

        // A lost metadata connection: background work does not log in again.
        expire("t6").await;
        let sql = format!("select id from information_schema.processlist where user = '{user}'");
        let (_, ids) = rows(admin.execute(&sql, 100).await.unwrap());
        for id in &ids.rows {
            // One may have ended meanwhile.
            let _ = admin
                .execute(&format!("kill {}", cells(id)[0].unwrap()), 1)
                .await;
        }
        // The first call may only notice the loss.
        for _ in 0..2 {
            session.schemas_as(Asking::Never).await.unwrap_err();
        }
        assert_eq!((fetched(), tokens.known()), (5, None));
        session.schemas().await.unwrap();
        assert_eq!(fetched(), 6);

        // The second rejection is the server's error.
        run(format!("alter user {user} identified by 'other'")).await;
        let err = test_connection(&target).await.unwrap_err();
        assert!(err.message.contains("Access denied"), "{err}");
        assert_eq!((fetched(), tokens.known()), (7, None));
        run(format!("drop user {user}")).await;
    }
}

#[tokio::test]
async fn reports_warnings_when_the_result_ends() {
    for server in servers() {
        let (session, database) = server.with_database("messages").await;
        let (send, mut messages) = tokio::sync::mpsc::unbounded_channel();
        let sink: querymoon_db::driver::MessageSink =
            std::sync::Arc::new(move |level, text| send.send((level, text)).unwrap());
        session
            .execute_reporting(
                "select cast('oops' as unsigned) union all select 2",
                1,
                CellValues::Clipped,
                Some(sink.clone()),
            )
            .await
            .unwrap();
        assert!(messages.try_recv().is_err());
        session.fetch(1).await.unwrap();
        let (level, text) = messages.try_recv().unwrap();
        assert_eq!(level, "Warning");
        assert!(text.contains("oops"), "{text}");
        session
            .execute_reporting(
                "drop temporary table if exists querymoon_absent",
                1,
                CellValues::Clipped,
                Some(sink.clone()),
            )
            .await
            .unwrap();
        let (level, text) = messages.try_recv().unwrap();
        assert_eq!(level, "Note");
        assert!(text.contains("querymoon_absent"), "{text}");
        session
            .execute("create temporary table progress (n int)", 1)
            .await
            .unwrap();
        session
            .execute_reporting(
                "insert into progress values (1),(2)",
                1,
                CellValues::Clipped,
                Some(sink),
            )
            .await
            .unwrap();
        let (level, text) = messages.try_recv().unwrap();
        assert_eq!(level, "Info");
        assert!(text.contains("Records"), "{text}");
        server.drop_database(session, &database).await;
    }
}

#[tokio::test]
async fn warnings_before_a_server_error_survive_the_failure() {
    for server in servers() {
        let (session, database) = server.with_database("failed_messages").await;
        for sql in [
            "set sql_mode=''",
            "create table t (i int primary key)",
            "insert into t values (1),(2),(3)",
        ] {
            session.execute(sql, 1).await.unwrap();
        }
        let (send, mut messages) = tokio::sync::mpsc::unbounded_channel();
        let sink: querymoon_db::driver::MessageSink =
            std::sync::Arc::new(move |level, text| send.send((level, text)).unwrap());
        // The first insert value warns and converts to zero. The second fails.
        let error = session
            .execute_reporting(
                "insert into t values ('oops'),(0)",
                1,
                CellValues::Clipped,
                Some(sink.clone()),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("Duplicate entry"), "{error}");
        let (level, text) = messages.try_recv().unwrap();
        assert_eq!(level, "Warning");
        assert!(text.contains("oops"), "{text}");
        assert!(messages.try_recv().is_err());

        // The third row fails while reading the result, either on the first
        // page or on a later fetch, depending on the page size.
        for size in [10, 1] {
            let result=session.execute_reporting(
                "select case a.i when 1 then cast('oops' as unsigned) when 3 then (select b.i from t b where b.i <= a.i) else a.i end from t a order by a.i",
                size,CellValues::Clipped,Some(sink.clone())).await;
            let error = if size == 1 {
                result.unwrap();
                session.fetch(1).await.unwrap_err().0
            } else {
                result.unwrap_err().message
            };
            assert!(
                error.contains("Subquery returns more than 1 row"),
                "{error}"
            );
            let (level, text) = messages.try_recv().unwrap();
            assert_eq!(level, "Warning");
            assert!(text.contains("oops"), "{text}");
            assert!(messages.try_recv().is_err());
        }
        server.drop_database(session, &database).await;
    }
}
