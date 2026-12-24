//! Saving edited result cells (decision record 0032): whether a result can be
//! edited, the statements shown in Neovim for review, and applying them in the
//! connection's session, all or nothing.

use super::{Execution, QueryEvent, lock};
use crate::editing::{self, EditTarget, Editability, RowEdit, RowUpdate};
use querymoon_db::config::ConnectionId;
use querymoon_db::driver::{
    FAILED_TRANSACTION, LOST_TRANSACTION, ResultColumn, Session, TransactionState,
};
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Why a statement that changes data has no editable result.
pub const NOT_EDITABLE_MODIFYING: &str =
    "This statement changes data; its result is not edited (only results of queries are)";

/// Answer to applying or aborting edits that are no longer waiting.
pub const NOTHING_PENDING: &str = "These changes are no longer waiting (applied or aborted)";

/// Why edits fail when their connection was lost meanwhile.
const LOST: &str = "the connection to the server was lost; its transaction is gone";

/// Savepoint that lets edits inside an open transaction fail on their own.
const SAVEPOINT: &str = "querymoon_edits";

/// Edits waiting in Neovim's preview to be applied or aborted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingEdits {
    id: u64,
    run_id: u64,
    index: usize,
    connection: ConnectionId,
    table: String,
    updates: Vec<RowUpdate>,
}

/// The statements to show for review; applying or aborting refers to `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditPreview {
    pub id: u64,
    /// What is changed, e.g. `2 rows of public.users on local-pg`.
    pub title: String,
    /// The statements, each ending with `;`.
    pub statements: Vec<String>,
}

/// Why applying failed, and the row to point at.
struct Failure {
    row: Option<usize>,
    message: String,
}

impl Failure {
    fn new(message: impl Into<String>) -> Self {
        Self {
            row: None,
            message: message.into(),
        }
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

impl Execution {
    /// Keeps the columns of a statement's result (they say where values come from).
    pub(super) fn remember_columns(&self, run_id: u64, index: usize, columns: &[ResultColumn]) {
        if let Some(held) = lock(&self.held)
            .get_mut(&run_id)
            .and_then(|run| run.statements.get_mut(index))
        {
            held.columns = columns.to_vec();
            held.target = None;
        }
    }

    /// Where a statement's result can be written back to, worked out once
    /// (the source columns and the table's primary key, on the metadata
    /// connection).
    async fn edit_target(
        &self,
        run_id: u64,
        index: usize,
    ) -> Result<Result<EditTarget, String>, String> {
        let statement = self.statement(run_id, index)?;
        if let Some(target) = statement.target {
            return Ok(target);
        }
        let target = if !statement.read_only {
            Err(NOT_EDITABLE_MODIFYING.to_owned())
        } else if statement.columns.is_empty() {
            Err("This statement has no result set".to_owned())
        } else if let Err(reason) = editing::reads_rows_once(
            &statement.sql,
            self.sessions.dialect(&statement.connection)?,
        ) {
            Err(reason)
        } else {
            let session = self.sessions.session(&statement.connection).await?;
            find_target(&session, &statement.columns)
                .await
                .map_err(|e| format!("Cannot tell whether this result can be edited: {e}"))?
        };
        if let Some(held) = lock(&self.held)
            .get_mut(&run_id)
            .and_then(|run| run.statements.get_mut(index))
        {
            held.target = Some(target.clone());
        }
        Ok(target)
    }

    /// Whether a statement's result can be edited, and which columns.
    ///
    /// # Errors
    ///
    /// The run is gone, or the database could not be asked.
    pub async fn editability(&self, run_id: u64, index: usize) -> Result<Editability, String> {
        Ok(Editability::of(&self.edit_target(run_id, index).await?))
    }

    /// Turns edited rows of a result into the statements that save them and
    /// keeps them until they are applied or aborted. Edits waiting from before
    /// are aborted (one preview at a time).
    ///
    /// # Errors
    ///
    /// The result cannot be edited, an edit does not fit it, or nothing changes.
    pub async fn preview_edits(
        &self,
        run_id: u64,
        index: usize,
        edits: &[RowEdit],
    ) -> Result<EditPreview, String> {
        let target = self.edit_target(run_id, index).await??;
        let updates = target.updates(edits)?;
        if updates.is_empty() {
            return Err("Nothing changed".to_owned());
        }
        let connection = self.statement(run_id, index)?.connection;
        let table = target.qualified_name();
        let pending = PendingEdits {
            id: self.id(),
            run_id,
            index,
            connection,
            table,
            updates,
        };
        let preview = EditPreview {
            id: pending.id,
            title: format!(
                "{} of {} on {}",
                plural(pending.updates.len(), "row"),
                pending.table,
                self.sessions.label(&pending.connection)
            ),
            statements: pending
                .updates
                .iter()
                .map(|u| format!("{};", u.sql))
                .collect(),
        };
        let replaced = lock(&self.pending_edits).replace(pending);
        if let Some(old) = replaced {
            self.emit(QueryEvent::EditsAborted {
                run_id: old.run_id,
                index: old.index,
            });
        }
        Ok(preview)
    }

    /// Takes the waiting edits with this id.
    fn take_pending(&self, id: u64) -> Option<PendingEdits> {
        let mut pending = lock(&self.pending_edits);
        if pending.as_ref().is_some_and(|p| p.id == id) {
            pending.take()
        } else {
            None
        }
    }

    /// Drops the waiting edits with this id (their preview was closed).
    ///
    /// # Errors
    ///
    /// They are not waiting (any more).
    pub fn abort_edits(&self, id: u64) -> Result<String, String> {
        let pending = self.take_pending(id).ok_or(NOTHING_PENDING)?;
        self.emit(QueryEvent::EditsAborted {
            run_id: pending.run_id,
            index: pending.index,
        });
        Ok("Changes not applied; they are still in the grid".to_owned())
    }

    /// Drops the waiting edits of a statement's result, if there are any (the
    /// panel's Cancel while they are shown); returns whether there were.
    pub fn abort_edits_of(&self, run_id: u64, index: usize) -> bool {
        let pending = {
            let mut pending = lock(&self.pending_edits);
            if pending
                .as_ref()
                .is_some_and(|p| p.run_id == run_id && p.index == index)
            {
                pending.take()
            } else {
                None
            }
        };
        let Some(pending) = pending else {
            return false;
        };
        self.emit(QueryEvent::EditsAborted {
            run_id: pending.run_id,
            index: pending.index,
        });
        true
    }

    /// Drops whatever edits are waiting: their preview is gone with Neovim
    /// (restarted, exited or crashed), so no answer will come.
    pub fn abort_all_edits(&self) {
        let pending = lock(&self.pending_edits).take();
        if let Some(pending) = pending {
            self.emit(QueryEvent::EditsAborted {
                run_id: pending.run_id,
                index: pending.index,
            });
        }
    }

    /// Applies the waiting edits with this id in the connection's session: in a
    /// transaction of their own with auto-commit on, else inside the open (or a
    /// newly opened) transaction behind a savepoint. Every statement must match
    /// exactly one row; otherwise nothing is saved.
    ///
    /// # Errors
    ///
    /// They are not waiting, the connection is busy, a row conflicts, or the
    /// database refused; the message says what happened (nothing was saved).
    pub async fn apply_edits(&self, id: u64) -> Result<String, String> {
        let pending = self.take_pending(id).ok_or(NOTHING_PENDING)?;
        // Once started, applying ends its transaction or savepoint and reports,
        // also when the request is dropped.
        self.to_completion(move |me| async move { me.apply_and_report(&pending).await })
            .await
    }

    /// Applies edits and tells the result panel how it went.
    async fn apply_and_report(&self, pending: &PendingEdits) -> Result<String, String> {
        let (run_id, index) = (pending.run_id, pending.index);
        match self.apply(pending).await {
            Ok(message) => {
                self.emit(QueryEvent::EditsApplied {
                    run_id,
                    index,
                    message: message.clone(),
                });
                Ok(message)
            }
            Err(failure) => {
                let message = format!("Nothing saved: {}", failure.message);
                self.emit(QueryEvent::EditsFailed {
                    run_id,
                    index,
                    row: failure.row,
                    message: message.clone(),
                });
                Err(message)
            }
        }
    }

    async fn apply(&self, pending: &PendingEdits) -> Result<String, Failure> {
        let connection = &pending.connection;
        let busy = || {
            Failure::new(format!(
                "a query is running on {connection}; cancel it first"
            ))
        };
        if lock(&self.running).contains_key(connection) {
            return Err(busy());
        }
        let session = self
            .sessions
            .session(connection)
            .await
            .map_err(Failure::new)?;
        if let Err(err) = session.prepare_execution().await {
            // A transaction lost with the connection shows in the header.
            self.refresh_transaction(connection, &session).await;
            return Err(Failure::new(err.0));
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let Some(guard) = self.claim(connection, &cancelled) else {
            return Err(busy());
        };
        guard.arm(&session);
        self.replace_open_result(connection);
        let auto_commit = self.flags(connection).auto_commit;
        let result = apply_in_session(&session, &pending.updates, auto_commit).await;
        drop(guard);
        self.refresh_transaction(connection, &session).await;
        let own = result?;
        let label = self.sessions.label(connection);
        let rows = plural(pending.updates.len(), "row");
        Ok(if own {
            format!("{label}: saved {rows} of {}", pending.table)
        } else {
            format!(
                "{label}: changed {rows} of {} in the open transaction (commit to keep them)",
                pending.table
            )
        })
    }
}

/// Works out where a result's columns come from and whether its rows can be
/// written back.
async fn find_target(
    session: &Session,
    columns: &[ResultColumn],
) -> Result<Result<EditTarget, String>, querymoon_db::driver::DbError> {
    let origins: Vec<_> = columns.iter().map(|c| c.origin.clone()).collect();
    let sources = session.source_columns(&origins).await?;
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let table = match editing::single_table(&names, &sources) {
        Ok(table) => table,
        Err(reason) => return Ok(Err(reason)),
    };
    let table_columns = session.columns(&table.0, &table.1).await?;
    let kinds: Vec<_> = columns.iter().map(|c| c.kind).collect();
    let types = columns.iter().map(|c| c.data_type.clone()).collect();
    let strict = session.strict(&table.0, &table.1).await?;
    Ok(
        editing::target(session.dialect(), table, &sources, &kinds, &table_columns)
            .map(|target| target.with_types(types).with_strict(strict)),
    )
}

/// Runs the updates; returns whether they ran in a transaction of their own
/// (committed) rather than inside an open one.
async fn apply_in_session(
    session: &Session,
    updates: &[RowUpdate],
    auto_commit: bool,
) -> Result<bool, Failure> {
    let db = |e: querymoon_db::driver::DbError| Failure::new(e.0);
    let state = session.transaction_state().await.map_err(db)?;
    match state {
        TransactionState::Failed => return Err(Failure::new(FAILED_TRANSACTION)),
        TransactionState::Lost => return Err(Failure::new(LOST_TRANSACTION)),
        TransactionState::Idle | TransactionState::Active => {}
    }
    let own = state == TransactionState::Idle && auto_commit;
    if state == TransactionState::Idle {
        session.begin().await.map_err(db)?;
    }
    // The transaction lives on this connection; statements on a new one (the
    // session reconnects quietly) would commit on their own.
    let generation = session.exec_generation();
    let same_connection = || {
        if session.exec_generation() == generation {
            Ok(())
        } else {
            Err(Failure::new(LOST))
        }
    };
    let statement = |sql: String| async move {
        session
            .execute(&sql, 1)
            .await
            .map(drop)
            .map_err(|e| Failure::new(e.message))
    };
    if !own {
        statement(format!("savepoint {SAVEPOINT}")).await?;
        same_connection()?;
    }
    let result = run_updates(session, updates, generation).await;
    let ended = match (&result, own) {
        (Ok(()), true) => match same_connection() {
            // A transaction no longer open was lost with its connection:
            // committing would do nothing and look like success.
            Ok(()) => match session.transaction_state().await.map_err(db)? {
                TransactionState::Active => session.commit().await.map_err(db),
                _ => Err(Failure::new(LOST)),
            },
            Err(lost) => Err(lost),
        },
        (Ok(()), false) => match same_connection() {
            Ok(()) => statement(format!("release savepoint {SAVEPOINT}")).await,
            Err(lost) => Err(lost),
        },
        (Err(_), true) => session.rollback().await.map_err(db),
        (Err(_), false) if same_connection().is_err() => Ok(()),
        (Err(_), false) => match statement(format!("rollback to savepoint {SAVEPOINT}")).await {
            Ok(()) => statement(format!("release savepoint {SAVEPOINT}")).await,
            Err(err) => Err(err),
        },
    };
    result?;
    ended?;
    Ok(own)
}

/// Runs each update; stops at the first that fails or does not match exactly
/// one row.
async fn run_updates(
    session: &Session,
    updates: &[RowUpdate],
    generation: u64,
) -> Result<(), Failure> {
    for update in updates {
        let row = update.row + 1;
        let failure = |message: String| Failure {
            row: Some(update.row),
            message,
        };
        match session.execute_update(&update.sql, generation).await {
            Ok(1) => {}
            Ok(0) => {
                return Err(failure(format!(
                    "row {row} was changed or deleted since it was loaded; run the statement again"
                )));
            }
            Ok(n) => {
                return Err(failure(format!(
                    "row {row} matched {n} rows instead of one"
                )));
            }
            Err(err) => return Err(failure(format!("row {row}: {}", err.message))),
        }
    }
    Ok(())
}

/// Against real PostgreSQL and MySQL / MariaDB servers (when their URLs are
/// set): loaded values match what the server stores, for types that compare
/// badly (json, floats, booleans, time stamps), and a failure inside an open
/// transaction leaves it usable.
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::execution::{QueryEvent, Sessions, StatementResult};
    use querymoon_db::config::{MysqlConfig, PasswordSource, PostgresConfig, SslMode};
    use querymoon_db::driver::{Cell, ConnectTarget, Outcome};
    use querymoon_db::split::Dialect;
    use querymoon_lsp::execute::{BoxFuture, Executor, RunOutcome, RunRequest};
    use std::sync::Mutex;

    struct Server {
        target: ConnectTarget,
        session: tokio::sync::OnceCell<Arc<Session>>,
    }

    impl Sessions for Server {
        fn session<'a>(
            &'a self,
            _: &'a ConnectionId,
        ) -> BoxFuture<'a, Result<Arc<Session>, String>> {
            Box::pin(async move {
                self.session
                    .get_or_try_init(|| async {
                        Session::connect(&self.target)
                            .await
                            .map(Arc::new)
                            .map_err(|e| e.message)
                    })
                    .await
                    .cloned()
            })
        }

        fn separate<'a>(&'a self, _: &'a ConnectionId) -> BoxFuture<'a, Result<Session, String>> {
            Box::pin(async move { Session::connect(&self.target).await.map_err(|e| e.message) })
        }

        fn dialect(&self, _: &ConnectionId) -> Result<Dialect, String> {
            Ok(match self.target {
                ConnectTarget::Postgres { .. } => Dialect::Postgres,
                ConnectTarget::Mysql { .. } => Dialect::Mysql,
                ConnectTarget::Sqlite { .. } => Dialect::Sqlite,
            })
        }
    }

    /// `scheme://user:password@host:port/path` → (user, password, host, port, path).
    fn parts(url: &str) -> (String, String, String, u16, String) {
        let rest = url.split_once("://").unwrap().1;
        let (credentials, location) = rest.rsplit_once('@').unwrap();
        let (user, password) = credentials.split_once(':').unwrap();
        let (address, path) = location.split_once('/').unwrap_or((location, ""));
        let (host, port) = address.rsplit_once(':').unwrap();
        (
            user.into(),
            password.into(),
            host.into(),
            port.parse().unwrap(),
            path.into(),
        )
    }

    pub(in crate::execution) fn postgres() -> Option<ConnectTarget> {
        let url = std::env::var("QUERYMOON_TEST_POSTGRES_URL").ok()?;
        let (user, password, host, port, path) = parts(&url);
        Some(ConnectTarget::Postgres {
            config: PostgresConfig {
                host,
                port,
                database: if path.is_empty() {
                    "postgres".into()
                } else {
                    path
                },
                user,
                ssl_mode: SslMode::Prefer,
                password: PasswordSource::Keyring,
                default_schema: None,
            },
            password: Some(password),
        })
    }

    pub(in crate::execution) fn mysql(var: &str) -> Option<ConnectTarget> {
        let url = std::env::var(var).ok()?;
        let (user, password, host, port, _) = parts(url.trim_end_matches('/'));
        Some(ConnectTarget::Mysql {
            config: MysqlConfig {
                host,
                port,
                database: None,
                user,
                ssl_mode: SslMode::Prefer,
                password: PasswordSource::Keyring,
            },
            password: Some(password),
        })
    }

    pub(in crate::execution) struct Fixture {
        pub(in crate::execution) execution: Arc<Execution>,
        pub(in crate::execution) events: Arc<Mutex<Vec<QueryEvent>>>,
    }

    pub(in crate::execution) fn fixture(target: ConnectTarget) -> Fixture {
        let events: Arc<Mutex<Vec<QueryEvent>>> = Arc::default();
        let record = Arc::clone(&events);
        Fixture {
            execution: Execution::new(
                Arc::new(Server {
                    target,
                    session: tokio::sync::OnceCell::new(),
                }),
                Arc::new(move |e| record.lock().unwrap().push(e)),
                100,
                None,
            )
            .shared(),
            events,
        }
    }

    pub(in crate::execution) fn db() -> ConnectionId {
        ConnectionId::new("db").unwrap()
    }

    /// Runs one statement; returns the run id and the rows it returned.
    pub(in crate::execution) async fn run(f: &Fixture, sql: &str) -> (u64, Vec<Vec<Cell>>) {
        let (progress, _) = tokio::sync::mpsc::unbounded_channel();
        let outcome = f
            .execution
            .run(
                RunRequest {
                    originals: vec![],
                    explain: None,
                    uri: "file:///w/e.sql".into(),
                    path: Some("/w/e.sql".into()),
                    connection: db(),
                    statements: vec![sql.to_owned()],
                },
                progress,
            )
            .await;
        assert_eq!(outcome, RunOutcome::Completed, "{sql}");
        let events = f.events.lock().unwrap();
        let run_id = events
            .iter()
            .rev()
            .find_map(|e| match e {
                QueryEvent::RunStarted { run_id, .. } => Some(*run_id),
                _ => None,
            })
            .unwrap();
        let rows = events
            .iter()
            .rev()
            .find_map(|e| match e {
                QueryEvent::StatementFinished {
                    run_id: r,
                    result:
                        StatementResult::Ok {
                            outcome: Outcome::Rows { page, .. },
                            ..
                        },
                    ..
                } if *r == run_id => Some(page.rows.clone()),
                _ => None,
            })
            .unwrap_or_default();
        (run_id, rows)
    }

    /// Edits every column but the first (the key) of the first loaded row.
    pub(in crate::execution) fn edit_all(original: &[Cell], values: &[&str]) -> RowEdit {
        RowEdit {
            row: 0,
            original: original.to_vec(),
            changes: values
                .iter()
                .enumerate()
                .map(|(i, value)| editing::CellChange {
                    column: i + 1,
                    value: Some((*value).to_owned()),
                })
                .collect(),
        }
    }

    pub(in crate::execution) async fn apply(
        f: &Fixture,
        run_id: u64,
        edits: &[RowEdit],
    ) -> Result<String, String> {
        let preview = f.execution.preview_edits(run_id, 0, edits).await?;
        f.execution.apply_edits(preview.id).await
    }

    async fn round_trip(f: &Fixture, select: &str, values: &[&str], same: &[&str]) {
        let (run_id, rows) = run(f, select).await;
        let loaded = rows[0].clone();
        // The loaded values match: no false conflicts.
        apply(f, run_id, &[edit_all(&loaded, values)])
            .await
            .unwrap();
        let (run_id, rows) = run(f, select).await;
        let stored: Vec<Option<&str>> = rows[0][1..].iter().map(Option::as_deref).collect();
        let expected: Vec<Option<&str>> = same.iter().copied().map(Some).collect();
        assert_eq!(stored, expected);
        // The row as first loaded is stale now.
        let err = apply(f, run_id, &[edit_all(&loaded, values)]).await;
        let err = err.unwrap_err();
        assert!(err.contains("changed or deleted"), "{err}");
        // A failure inside an open transaction leaves it open and usable.
        f.execution.set_auto_commit(&db(), false);
        run(f, &format!("{select} for update")).await;
        let mut bad = edit_all(&rows[0], &[]);
        bad.changes.push(editing::CellChange {
            column: 1,
            value: Some("not valid for this type".into()),
        });
        assert!(apply(f, run_id, &[bad]).await.is_err());
        assert_eq!(
            f.execution.session_state(&db()).transaction,
            TransactionState::Active
        );
        let (_, again) = run(f, select).await;
        assert_eq!(again, rows);
        f.execution
            .end_transaction(&db(), crate::execution::TransactionEnd::Rollback)
            .await
            .unwrap();
        f.execution.set_auto_commit(&db(), true);
    }

    #[tokio::test]
    async fn postgres_values_round_trip() {
        let Some(target) = postgres() else {
            eprintln!("skipped: QUERYMOON_TEST_POSTGRES_URL is not set");
            return;
        };
        let f = fixture(target);
        let schema = format!("qm_edit_{}", std::process::id());
        for sql in [
            format!("drop schema if exists {schema} cascade"),
            format!("create schema {schema}"),
            format!(
                "create table {schema}.\"T\" (id int primary key, ts timestamptz, doc json, \
                 f real, b boolean, n numeric(10, 2), t text, a int[], c char(5))"
            ),
            // Loaded values with a backslash compare as escape strings.
            format!(
                "insert into {schema}.\"T\" values (1, '2026-01-02 03:04:05+00', '{{\"a\": 1}}', \
                 1.1, true, 1.50, 'a\\b', '{{1,2}}', 'ab')"
            ),
        ] {
            run(&f, &sql).await;
        }
        let select = format!("select * from {schema}.\"T\"");
        let (run_id, _) = run(&f, &select).await;
        let Editability::Editable { table, .. } = f.execution.editability(run_id, 0).await.unwrap()
        else {
            panic!("not editable");
        };
        assert_eq!(table, format!("{schema}.\"T\""));
        round_trip(
            &f,
            &select,
            &[
                "2026-02-03 00:00:00+00",
                "{\"b\": 2}",
                "2.5",
                "false",
                "2.25",
                "it's \\ ok",
                "{3}",
                "cd",
            ],
            &[
                "2026-02-03 00:00:00+00",
                "{\"b\": 2}",
                "2.5",
                "false",
                "2.25",
                "it's \\ ok",
                "{3}",
                // char(5) keeps its padding (and compares with it).
                "cd   ",
            ],
        )
        .await;
        run(&f, &format!("drop schema {schema} cascade")).await;
    }

    #[tokio::test]
    async fn mysql_values_round_trip() {
        for var in ["QUERYMOON_TEST_MYSQL_URL", "QUERYMOON_TEST_MARIADB_URL"] {
            let Some(target) = mysql(var) else {
                eprintln!("skipped: {var} is not set");
                continue;
            };
            let f = fixture(target);
            let database = format!("qm_edit_{}", std::process::id());
            for sql in [
                format!("drop database if exists {database}"),
                format!("create database {database}"),
                format!(
                    "create table {database}.t (id int primary key, dt datetime(3), doc json, \
                     f float, d double, n decimal(10, 2), t text, e enum('a', 'b'))"
                ),
                format!(
                    "insert into {database}.t values (1, '2026-01-02 03:04:05.250', '{{\"a\": 1}}', \
                     1.1, 0.1, 1.50, 'a\\\\b', 'a')"
                ),
            ] {
                run(&f, &sql).await;
            }
            let select = format!("select * from {database}.t");
            round_trip(
                &f,
                &select,
                // `n` keeps its value (1.5 = 1.50): matched, not changed.
                &[
                    "2026-02-03 00:00:00.000",
                    "{\"b\": 2}",
                    "2.5",
                    "0.2",
                    "1.5",
                    "it's \\ ok",
                    "b",
                ],
                &[
                    "2026-02-03 00:00:00.000",
                    "{\"b\": 2}",
                    "2.5",
                    "0.2",
                    "1.50",
                    "it's \\ ok",
                    "b",
                ],
            )
            .await;
            run(&f, &format!("drop database {database}")).await;
        }
    }

    /// Edits the row of a binary key, then the same row as first loaded (stale).
    async fn binary_key_round_trip(f: &Fixture, select: &str) {
        let (run_id, rows) = run(f, select).await;
        assert_eq!(
            rows[0],
            [Some("\\x00015c27ff".to_owned()), Some("a".to_owned())]
        );
        apply(f, run_id, &[edit_all(&rows[0], &["b"])])
            .await
            .unwrap();
        let (run_id, again) = run(f, select).await;
        assert_eq!(again[0][1].as_deref(), Some("b"));
        let err = apply(f, run_id, &[edit_all(&rows[0], &["c"])])
            .await
            .unwrap_err();
        assert!(err.contains("changed or deleted"), "{err}");
    }

    #[tokio::test]
    async fn postgres_binary_keys() {
        let Some(target) = postgres() else {
            eprintln!("skipped: QUERYMOON_TEST_POSTGRES_URL is not set");
            return;
        };
        let f = fixture(target);
        let schema = format!("qm_edit_bin_{}", std::process::id());
        for sql in [
            format!("drop schema if exists {schema} cascade"),
            format!("create schema {schema}"),
            format!("create table {schema}.t (k bytea primary key, v text)"),
            format!("insert into {schema}.t values ('\\x00015c27ff', 'a')"),
        ] {
            run(&f, &sql).await;
        }
        binary_key_round_trip(&f, &format!("select k, v from {schema}.t")).await;
        run(&f, &format!("drop schema {schema} cascade")).await;
    }

    #[tokio::test]
    async fn mysql_binary_keys() {
        for var in ["QUERYMOON_TEST_MYSQL_URL", "QUERYMOON_TEST_MARIADB_URL"] {
            let Some(target) = mysql(var) else {
                eprintln!("skipped: {var} is not set");
                continue;
            };
            let f = fixture(target);
            let database = format!("qm_edit_bin_{}", std::process::id());
            for sql in [
                format!("drop database if exists {database}"),
                format!("create database {database}"),
                format!("create table {database}.t (k varbinary(16) primary key, v text)"),
                format!("insert into {database}.t values (X'00015c27ff', 'a')"),
            ] {
                run(&f, &sql).await;
            }
            binary_key_round_trip(&f, &format!("select k, v from {database}.t")).await;
            run(&f, &format!("drop database {database}")).await;
        }
    }
}
