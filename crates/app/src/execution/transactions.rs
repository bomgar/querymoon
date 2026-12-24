//! Transactions of a connection's session (decision record 0027): auto-commit
//! per session, the transaction state as the database reports it, commit and
//! rollback. Every change is published as a [`SessionState`] for the
//! connection header above the editor.

use super::{Execution, QueryEvent, StatementResult, lock, millis};
use querymoon_db::config::ConnectionId;
use querymoon_db::driver::{LOST_TRANSACTION, Outcome, Session, TransactionState, command_of};
use querymoon_db::split::{Dialect, plain_rollback};
use querymoon_lsp::execute::{BoxFuture, ProgressSink, RunOutcome, RunRequest, TransactionAction};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// What the connection header shows about a connection's session. Grows with
/// what the header needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub connection_id: String,
    /// The connection's name (its id when it has none).
    pub label: String,
    /// The database the session uses (PostgreSQL; decision record 0029):
    /// switched to in the tree, else the configured one. `None` for SQLite.
    pub database: Option<String>,
    /// Statements commit on their own; off: a run opens a transaction first.
    pub auto_commit: bool,
    pub transaction: TransactionState,
}

/// Tauri event carrying [`SessionState`]s.
pub const SESSION_STATE_EVENT: &str = "session-state";

/// Tauri event asking the frontend what to do with open transactions before
/// the app quits; carries the [`SessionState`]s with an open, failed or lost
/// one.
pub const QUIT_TRANSACTIONS_EVENT: &str = "quit-open-transactions";

/// Receives session state changes (the Tauri glue forwards them to the webview).
pub type SessionSink = Arc<dyn Fn(SessionState) + Send + Sync>;

/// How to end a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum TransactionEnd {
    Commit,
    Rollback,
}

/// The per-session settings and state kept by the app.
#[derive(Debug, Clone, Copy)]
pub(super) struct Flags {
    pub(super) auto_commit: bool,
    transaction: TransactionState,
}

impl Default for Flags {
    fn default() -> Self {
        Self {
            auto_commit: true,
            transaction: TransactionState::Idle,
        }
    }
}

impl Execution {
    pub(super) fn flags(&self, connection: &ConnectionId) -> Flags {
        lock(&self.transactions)
            .get(connection)
            .copied()
            .unwrap_or_default()
    }

    fn update(&self, connection: &ConnectionId, change: impl FnOnce(&mut Flags)) -> SessionState {
        change(
            lock(&self.transactions)
                .entry(connection.clone())
                .or_default(),
        );
        let state = self.session_state(connection);
        (self.session_events)(state.clone());
        state
    }

    /// The session state of a connection (auto-commit on and no transaction
    /// when it has no session).
    #[must_use]
    pub fn session_state(&self, connection: &ConnectionId) -> SessionState {
        let flags = self.flags(connection);
        SessionState {
            connection_id: connection.to_string(),
            label: self.sessions.label(connection),
            database: self.sessions.database(connection),
            auto_commit: flags.auto_commit,
            transaction: flags.transaction,
        }
    }

    /// Switches auto-commit of a connection's session. Switching it on leaves an
    /// open transaction open until it is committed or rolled back.
    pub fn set_auto_commit(&self, connection: &ConnectionId, on: bool) -> SessionState {
        self.update(connection, |flags| flags.auto_commit = on)
    }

    /// Sessions with an open, failed or lost transaction.
    #[must_use]
    pub fn open_transactions(&self) -> Vec<SessionState> {
        let mut open: Vec<ConnectionId> = lock(&self.transactions)
            .iter()
            .filter(|(_, flags)| flags.transaction != TransactionState::Idle)
            .map(|(id, _)| id.clone())
            .collect();
        open.sort();
        open.iter().map(|id| self.session_state(id)).collect()
    }

    /// Asks the database for the session's transaction state and publishes it.
    /// When the database cannot be asked, the connection is broken and its
    /// transaction lost.
    pub(super) async fn refresh_transaction(&self, connection: &ConnectionId, session: &Session) {
        let state = session.transaction_state().await.unwrap_or_else(|err| {
            tracing::warn!("cannot read the transaction state of {connection}: {err}");
            TransactionState::Idle
        });
        self.update(connection, |flags| flags.transaction = state);
    }

    /// With auto-commit off, opens a transaction unless one is open already.
    /// A lost one is refused: it must be rolled back first.
    pub(super) async fn begin_if_manual(
        &self,
        connection: &ConnectionId,
        session: &Session,
    ) -> Result<(), String> {
        if self.flags(connection).auto_commit {
            return Ok(());
        }
        match session.transaction_state().await.map_err(|e| e.0)? {
            TransactionState::Idle => session.begin().await.map_err(|e| e.0),
            TransactionState::Active | TransactionState::Failed => Ok(()),
            TransactionState::Lost => Err(LOST_TRANSACTION.to_owned()),
        }
    }

    /// The session closed: its transaction is gone and auto-commit is back on.
    /// Always published: the session may come back for another database (a
    /// switch, or a changed `connection.toml`).
    pub(super) fn forget_session(&self, connection: &ConnectionId) {
        lock(&self.transactions).remove(connection);
        (self.session_events)(self.session_state(connection));
    }

    /// Commits or rolls back the transaction of a connection's session; nothing
    /// happens without one. Closes the connection's open result.
    ///
    /// # Errors
    ///
    /// A query is running on the connection, the transaction failed (commit), or
    /// the database refused.
    pub async fn end_transaction(
        &self,
        connection: &ConnectionId,
        end: TransactionEnd,
    ) -> Result<SessionState, String> {
        // A commit or rollback that was sent finishes and updates the header,
        // also when the request is dropped.
        let connection = connection.clone();
        self.to_completion(move |me| async move { me.end_transaction_now(&connection, end).await })
            .await
    }

    async fn end_transaction_now(
        &self,
        connection: &ConnectionId,
        end: TransactionEnd,
    ) -> Result<SessionState, String> {
        if self.flags(connection).transaction == TransactionState::Idle {
            return Ok(self.session_state(connection));
        }
        let busy = || format!("A query is running on {connection}; cancel it first");
        if lock(&self.running).contains_key(connection) {
            return Err(busy());
        }
        let session = self.sessions.session(connection).await?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let Some(guard) = self.claim(connection, &cancelled) else {
            return Err(busy());
        };
        guard.arm(&session);
        let (result, verb) = match end {
            TransactionEnd::Commit => (session.commit().await, "commit"),
            TransactionEnd::Rollback => (session.rollback().await, "rollback"),
        };
        self.close_open_result(
            connection,
            &format!("Closed by the {verb}; run the statement again to see more rows"),
        );
        drop(guard);
        self.refresh_transaction(connection, &session).await;
        result.map_err(|e| e.0)?;
        Ok(self.session_state(connection))
    }

    /// A transaction action from the language server; the message says what
    /// happened.
    pub(super) fn transaction_action(
        &self,
        connection: &ConnectionId,
        action: TransactionAction,
    ) -> BoxFuture<'_, Result<String, String>> {
        let connection = connection.clone();
        Box::pin(async move {
            let before = self.session_state(&connection);
            let label = &before.label;
            let open = before.transaction != TransactionState::Idle;
            // Short: longer messages make Neovim wait for Enter in narrow windows.
            let end = match action {
                TransactionAction::ToggleAutoCommit => {
                    let after = self.set_auto_commit(&connection, !before.auto_commit);
                    return Ok(match (after.auto_commit, open) {
                        (true, true) => format!("{label}: auto-commit on, transaction still open"),
                        (true, false) => format!("{label}: auto-commit on"),
                        (false, _) => format!("{label}: auto-commit off"),
                    });
                }
                TransactionAction::Commit => TransactionEnd::Commit,
                TransactionAction::Rollback => TransactionEnd::Rollback,
            };
            if !open {
                return Ok(format!("{label}: no open transaction"));
            }
            self.end_transaction(&connection, end).await?;
            Ok(match end {
                TransactionEnd::Commit => format!("{label}: committed"),
                TransactionEnd::Rollback => format!("{label}: rolled back"),
            })
        })
    }
}

/// Whether a run only rolls back the transaction: one statement, a plain
/// `ROLLBACK` (see [`plain_rollback`]). Typed while the transaction is lost, it
/// does what Rollback does.
pub(super) fn only_rolls_back(statements: &[String], dialect: Dialect) -> bool {
    matches!(statements, [sql] if plain_rollback(sql, dialect))
}

impl Execution {
    /// Whether the run is a lone `ROLLBACK` ([`only_rolls_back`]) while the
    /// session's transaction is lost (asks the database only for such runs).
    pub(super) async fn typed_rollback_of_lost(
        &self,
        request: &RunRequest,
        session: &Session,
    ) -> bool {
        only_rolls_back(&request.statements, session.dialect())
            && matches!(
                session.transaction_state().await,
                Ok(TransactionState::Lost)
            )
    }

    /// A run of a lone `ROLLBACK` ([`only_rolls_back`]) while the transaction
    /// is lost: ends the lost transaction like Rollback (nothing is sent to the
    /// server, which rolled it back already) and reports the statement as run.
    pub(super) async fn roll_back_lost(
        &self,
        request: &RunRequest,
        session: &Session,
        progress: &ProgressSink,
    ) -> RunOutcome {
        let run_id = self.id();
        self.emit(QueryEvent::RunStarted {
            run_id,
            path: request.path.clone(),
            connection_id: request.connection.to_string(),
            statements: request.statements.clone(),
            read_only: vec![false],
        });
        let _ = progress.send(0);
        self.emit(QueryEvent::StatementStarted { run_id, index: 0 });
        let started = Instant::now();
        self.refresh_transaction(&request.connection, session).await;
        let ended = self
            .end_transaction(&request.connection, TransactionEnd::Rollback)
            .await;
        let elapsed_ms = millis(started);
        let (result, outcome, status) = match ended {
            Ok(_) => (
                StatementResult::Ok {
                    outcome: Outcome::Done {
                        command: command_of(&request.statements[0]),
                        rows_affected: None,
                    },
                    result_id: None,
                },
                RunOutcome::Completed,
                super::RunStatus::Completed,
            ),
            Err(message) => (
                StatementResult::Error {
                    message: message.clone(),
                },
                RunOutcome::Failed {
                    index: 0,
                    message,
                    position: None,
                },
                super::RunStatus::Failed,
            ),
        };
        self.emit(QueryEvent::StatementFinished {
            run_id,
            index: 0,
            elapsed_ms,
            result,
        });
        self.emit(QueryEvent::RunFinished { run_id, status });
        outcome
    }
}

/// Against a real PostgreSQL (`QUERYMOON_TEST_POSTGRES_URL`), and MySQL and
/// MariaDB (`QUERYMOON_TEST_MYSQL_URL`, `QUERYMOON_TEST_MARIADB_URL`) for a
/// typed `ROLLBACK`: a transaction lost with its connection is shown and
/// refused, never committed or continued.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::edits::tests::{
        Fixture, apply, db, edit_all, fixture, mysql, postgres, run,
    };
    use querymoon_db::driver::ConnectTarget;
    use querymoon_lsp::execute::{Executor, RunOutcome, RunRequest};

    /// The backend pid of the session's execution connection.
    async fn backend_pid(f: &Fixture) -> String {
        let (_, rows) = run(f, "select pg_backend_pid()").await;
        rows[0][0].clone().unwrap()
    }

    /// Terminates the session's execution connection from another one.
    async fn terminate(f: &Fixture, target: &ConnectTarget) {
        kill(target, &backend_pid(f).await).await;
    }

    /// Terminates backend `pid` from another connection.
    async fn kill(target: &ConnectTarget, pid: &str) {
        let other = Session::connect(target).await.unwrap();
        other
            .execute(&format!("select pg_terminate_backend({pid})"), 1)
            .await
            .unwrap();
        other.close().await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    fn transaction(f: &Fixture) -> TransactionState {
        f.execution.session_state(&db()).transaction
    }

    async fn run_outcome(f: &Fixture, sql: &str) -> RunOutcome {
        let (progress, _) = tokio::sync::mpsc::unbounded_channel();
        let request = RunRequest {
            originals: vec![],
            explain: None,
            uri: "file:///w/e.sql".into(),
            path: Some("/w/e.sql".into()),
            connection: db(),
            statements: vec![sql.to_owned()],
        };
        f.execution.run(request, progress).await
    }

    /// Commit is refused and runs are, until Rollback; then all is well.
    async fn refused_until_rolled_back(f: &Fixture, table: &str) {
        assert_eq!(transaction(f), TransactionState::Lost);
        let err = f
            .execution
            .transaction_action(&db(), TransactionAction::Commit)
            .await
            .unwrap_err();
        assert_eq!(err, LOST_TRANSACTION, "never \"committed\"");
        assert_eq!(
            run_outcome(f, &format!("insert into {table} values (9, 'x')")).await,
            RunOutcome::Rejected(format!("db: {LOST_TRANSACTION}"))
        );
        assert_eq!(transaction(f), TransactionState::Lost);
        assert_eq!(f.execution.open_transactions().len(), 1);
        let done = f
            .execution
            .transaction_action(&db(), TransactionAction::Rollback)
            .await
            .unwrap();
        assert_eq!(done, "db: rolled back");
        assert_eq!(transaction(f), TransactionState::Idle);
    }

    #[tokio::test]
    async fn a_lost_transaction_is_shown_and_refused_until_rolled_back() {
        let Some(target) = postgres() else {
            eprintln!("skipped: QUERYMOON_TEST_POSTGRES_URL is not set");
            return;
        };
        let f = fixture(target.clone());
        let table = format!("qm_lost_tx_{}", std::process::id());
        run(&f, &format!("drop table if exists {table}")).await;
        run(
            &f,
            &format!("create table {table} (id int primary key, v text)"),
        )
        .await;
        run(&f, &format!("insert into {table} values (1, 'a')")).await;
        f.execution.set_auto_commit(&db(), false);

        // Commit after the loss fails and says why.
        run(&f, &format!("insert into {table} values (2, 'b')")).await;
        assert_eq!(transaction(&f), TransactionState::Active);
        terminate(&f, &target).await;
        let err = f
            .execution
            .end_transaction(&db(), TransactionEnd::Commit)
            .await
            .unwrap_err();
        assert_eq!(err, LOST_TRANSACTION);
        refused_until_rolled_back(&f, &table).await;

        // A manual-mode run after the loss is refused with the reason.
        run(&f, &format!("insert into {table} values (3, 'c')")).await;
        terminate(&f, &target).await;
        assert_eq!(
            run_outcome(&f, &format!("insert into {table} values (4, 'd')")).await,
            RunOutcome::Rejected(format!("db: {LOST_TRANSACTION}"))
        );
        refused_until_rolled_back(&f, &table).await;

        // Applying edited cells after the loss.
        let pid = backend_pid(&f).await;
        let (run_id, rows) = run(&f, &format!("select * from {table}")).await;
        kill(&target, &pid).await;
        let err = apply(&f, run_id, &[edit_all(&rows[0], &["z"])])
            .await
            .unwrap_err();
        assert_eq!(err, format!("Nothing saved: {LOST_TRANSACTION}"));
        refused_until_rolled_back(&f, &table).await;

        // Nothing of the lost transactions arrived.
        f.execution.set_auto_commit(&db(), true);
        let (_, rows) = run(&f, &format!("select id, v from {table}")).await;
        assert_eq!(rows, [[Some("1".to_owned()), Some("a".to_owned())]]);
        run(&f, &format!("drop table {table}")).await;
    }

    #[test]
    fn only_a_lone_plain_rollback_rolls_back() {
        let statements = |sql: &[&str]| sql.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(only_rolls_back(
            &statements(&["rollback"]),
            Dialect::Postgres
        ));
        assert!(only_rolls_back(&statements(&["ABORT;"]), Dialect::Postgres));
        assert!(only_rolls_back(
            &statements(&["rollback work"]),
            Dialect::Mysql
        ));
        assert!(!only_rolls_back(&statements(&[]), Dialect::Postgres));
        assert!(!only_rolls_back(
            &statements(&["rollback", "rollback"]),
            Dialect::Postgres
        ));
        assert!(!only_rolls_back(
            &statements(&["select 1", "rollback"]),
            Dialect::Postgres
        ));
        assert!(!only_rolls_back(
            &statements(&["rollback to savepoint s"]),
            Dialect::Postgres
        ));
        assert!(!only_rolls_back(&statements(&["abort"]), Dialect::Mysql));
    }

    /// Kills the session's execution connection from another one.
    async fn kill_execution(f: &Fixture, target: &ConnectTarget) {
        let postgres = matches!(target, ConnectTarget::Postgres { .. });
        let (_, rows) = run(
            f,
            if postgres {
                "select pg_backend_pid()"
            } else {
                "select connection_id()"
            },
        )
        .await;
        let id = rows[0][0].clone().unwrap();
        let other = Session::connect(target).await.unwrap();
        let sql = if postgres {
            format!("select pg_terminate_backend({id})")
        } else {
            format!("kill {id}")
        };
        other.execute(&sql, 1).await.unwrap();
        other.close().await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    /// A typed `ROLLBACK` (alone) ends a lost transaction like Rollback does;
    /// anything else, `ROLLBACK TO SAVEPOINT` and runs with more statements
    /// included, stays refused.
    async fn typed_rollback_ends_a_lost_transaction(target: ConnectTarget, rollback: &str) {
        let f = fixture(target.clone());
        f.execution.set_auto_commit(&db(), false);
        run(&f, "select 1").await;
        assert_eq!(transaction(&f), TransactionState::Active);
        kill_execution(&f, &target).await;
        let refused = RunOutcome::Rejected(format!("db: {LOST_TRANSACTION}"));
        assert_eq!(run_outcome(&f, "select 1").await, refused);
        assert_eq!(
            run_outcome(&f, "rollback to savepoint s").await,
            refused,
            "keeps the transaction"
        );
        let (progress, _) = tokio::sync::mpsc::unbounded_channel();
        let both = RunRequest {
            originals: vec![],
            explain: None,
            uri: "file:///w/e.sql".into(),
            path: Some("/w/e.sql".into()),
            connection: db(),
            statements: vec!["rollback".into(), "select 1".into()],
        };
        assert_eq!(f.execution.run(both, progress).await, refused);
        assert_eq!(transaction(&f), TransactionState::Lost);

        assert_eq!(run_outcome(&f, rollback).await, RunOutcome::Completed);
        assert_eq!(transaction(&f), TransactionState::Idle);
        let events = f.events.lock().unwrap().clone();
        let command = command_of(rollback);
        assert!(
            matches!(
                &events[events.len() - 2..],
                [
                    QueryEvent::StatementFinished {
                        index: 0,
                        result: StatementResult::Ok {
                            outcome: Outcome::Done { command: c, rows_affected: None },
                            result_id: None,
                        },
                        ..
                    },
                    QueryEvent::RunFinished {
                        status: crate::execution::RunStatus::Completed,
                        ..
                    },
                ] if *c == command
            ),
            "{events:#?}"
        );
        // The next run reconnects and, with auto-commit off, opens a new one.
        run(&f, "select 1").await;
        assert_eq!(transaction(&f), TransactionState::Active);
        // Typed right after the loss, before anything noticed it.
        kill_execution(&f, &target).await;
        assert_eq!(run_outcome(&f, rollback).await, RunOutcome::Completed);
        assert_eq!(transaction(&f), TransactionState::Idle);
        run(&f, "select 1").await;
        assert_eq!(transaction(&f), TransactionState::Active);
        f.execution
            .end_transaction(&db(), TransactionEnd::Rollback)
            .await
            .unwrap();
        // With auto-commit on, a transaction opened by SQL.
        f.execution.set_auto_commit(&db(), true);
        run(&f, "start transaction").await;
        assert_eq!(transaction(&f), TransactionState::Active);
        kill_execution(&f, &target).await;
        assert_eq!(run_outcome(&f, rollback).await, RunOutcome::Completed);
        assert_eq!(transaction(&f), TransactionState::Idle);
        run(&f, "select 1").await;
        assert_eq!(transaction(&f), TransactionState::Idle);
    }

    #[tokio::test]
    async fn a_typed_rollback_ends_a_lost_transaction() {
        match postgres() {
            Some(target) => {
                typed_rollback_ends_a_lost_transaction(target.clone(), "ROLLBACK;").await;
                typed_rollback_ends_a_lost_transaction(target, "abort work").await;
            }
            None => eprintln!("skipped: QUERYMOON_TEST_POSTGRES_URL is not set"),
        }
        for var in ["QUERYMOON_TEST_MYSQL_URL", "QUERYMOON_TEST_MARIADB_URL"] {
            let Some(target) = mysql(var) else {
                eprintln!("skipped: {var} is not set");
                continue;
            };
            typed_rollback_ends_a_lost_transaction(target, "-- undo\nrollback work").await;
        }
    }
}
