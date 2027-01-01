//! Running SQL for the language server: executes statements on the connection's
//! session, keeps track of what runs where (one run per connection), and reports
//! everything to the result panel as [`QueryEvent`]s.

mod edits;
mod transactions;
mod unfiltered;

pub use edits::{EditPreview, NOTHING_PENDING};

pub use transactions::{
    QUIT_TRANSACTIONS_EVENT, SESSION_STATE_EVENT, SessionSink, SessionState, TransactionEnd,
};

use crate::connections::Connections;
use crate::history::History;
use querymoon_db::config::{ConnectionId, Engine, UnfilteredWrites};
use querymoon_db::driver::catalog::Catalog;
use querymoon_db::driver::{
    Canceller, CellValues, ExecError, LOST_TRANSACTION, Outcome, Page, ResultColumn, Session,
};
use querymoon_db::explain;
use querymoon_db::split::Dialect;
use querymoon_lsp::execute::{
    BoxFuture, CheckUnavailable, Executor, Problem, ProgressSink, RunOutcome, RunRequest,
    TransactionAction, WriteCheck,
};
use querymoon_lsp::execute::{HistoryAction, HistoryEntry};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The statement wrapped to sort its result by column `column` (0-based position
/// in its output). Newlines keep a trailing `--` comment from swallowing the `)`.
#[must_use]
pub fn sorted_sql(sql: &str, column: usize, descending: bool) -> String {
    let direction = if descending { "desc" } else { "asc" };
    format!(
        "select * from (\n{sql}\n) as querymoon_sorted order by {} {direction}",
        column + 1
    )
}

/// How a result is sorted: by a column of its output (0-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub column: usize,
    pub descending: bool,
}

/// A statement of a run, as the backend keeps it: the result panel refers to it
/// by run id and index (it never sends SQL), and sorting and export run it again
/// from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldStatement {
    pub connection: ConnectionId,
    pub sql: String,
    /// Only reads, so it may run again (see [`querymoon_db::split::read_only`]).
    pub read_only: bool,
    /// The current sort of its result.
    pub sort: Option<Sort>,
    /// The columns of its result, once it ran (empty without a result set).
    pub columns: Vec<ResultColumn>,
    /// Whether its result can be edited (worked out when first asked).
    pub target: Option<Result<crate::editing::EditTarget, String>>,
}

impl HeldStatement {
    /// The SQL that produces its result as currently shown (sorted or not).
    #[must_use]
    pub fn current_sql(&self) -> String {
        match self.sort {
            Some(sort) => sorted_sql(&self.sql, sort.column, sort.descending),
            None => self.sql.clone(),
        }
    }
}

/// A run's statements, kept while the panel may show its results.
struct HeldRun {
    path: Option<PathBuf>,
    statements: Vec<HeldStatement>,
}

/// How many runs are kept at most (one per buffer; the oldest go first).
const MAX_HELD_RUNS: usize = 100;

/// Why a statement cannot run again.
pub const NOT_READ_ONLY: &str =
    "This statement changes data; it is not run again (copy the loaded rows instead)";

/// The result of running one statement on its own (e.g. re-sorted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct SingleResult {
    pub outcome: Outcome,
    /// Set when more rows can be fetched.
    pub result_id: Option<u64>,
    pub elapsed_ms: u64,
}

/// How a run ended, for the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum RunStatus {
    Completed,
    Failed,
    Cancelled,
}

/// What happened to one statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum StatementResult {
    Plan {
        plan: explain::ExecutionPlan,
    },
    /// It ran. `result_id` is set when more rows can be fetched.
    Ok {
        outcome: Outcome,
        result_id: Option<u64>,
    },
    Error {
        message: String,
    },
    Cancelled,
}

/// Events for the result panel. Results belong to the buffer (`path`) they were
/// run from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum QueryEvent {
    DatabaseMessage {
        run_id: u64,
        severity: String,
        text: String,
    },
    RunStarted {
        run_id: u64,
        path: Option<PathBuf>,
        connection_id: String,
        statements: Vec<String>,
        /// Per statement: whether it only reads (sorting and export are offered).
        read_only: Vec<bool>,
    },
    StatementStarted {
        run_id: u64,
        index: usize,
    },
    StatementFinished {
        run_id: u64,
        index: usize,
        elapsed_ms: u64,
        result: StatementResult,
    },
    RunFinished {
        run_id: u64,
        status: RunStatus,
    },
    /// A run that could not start (busy, connect failed, ...).
    RunRejected {
        path: Option<PathBuf>,
        connection_id: String,
        message: String,
    },
    /// The reviewed edits of a result are being applied: they can no longer be
    /// aborted. `EditsApplied` or `EditsFailed` with the same `id` follows.
    EditsApplying {
        id: u64,
        run_id: u64,
        index: usize,
    },
    /// Edits of a result were saved (the panel runs the statement again).
    /// Unless `committed`, they are part of the open transaction.
    EditsApplied {
        id: u64,
        run_id: u64,
        index: usize,
        committed: bool,
        message: String,
    },
    /// Saving edits of a result failed; nothing was saved. `row` is the loaded
    /// row that conflicted or failed, if one did.
    EditsFailed {
        id: u64,
        run_id: u64,
        index: usize,
        row: Option<usize>,
        message: String,
    },
    /// The review of a result's edits ended without applying them.
    EditsAborted {
        id: u64,
        run_id: u64,
        index: usize,
    },
    /// An open result was closed without being read to the end (idle too long,
    /// another statement ran on its connection, or the connection closed); its
    /// loaded rows stay, no more can be fetched.
    ResultClosed {
        connection_id: String,
        result_id: u64,
        message: String,
    },
}

/// Tauri event carrying [`QueryEvent`]s.
pub const QUERY_EVENT: &str = "query-event";

/// Receives the events (the Tauri glue forwards them to the webview).
pub type EventSink = Arc<dyn Fn(QueryEvent) + Send + Sync>;

/// Where a session comes from (the connection manager; a fake in tests).
pub trait Sessions: Send + Sync + 'static {
    /// The connection's session, for an action the user started: may ask for
    /// a password.
    fn session<'a>(&'a self, id: &'a ConnectionId) -> BoxFuture<'a, Result<Arc<Session>, String>>;
    /// The session for background work (live checks, completion): never asks
    /// for a password; `None` while it is not known yet.
    fn background_session<'a>(
        &'a self,
        id: &'a ConnectionId,
    ) -> BoxFuture<'a, Result<Option<Arc<Session>>, String>> {
        Box::pin(async move { self.session(id).await.map(Some) })
    }
    /// The session already open, if any: never connects (for the code action
    /// menu, which must not wait for a server).
    fn existing_session<'a>(
        &'a self,
        _id: &'a ConnectionId,
    ) -> BoxFuture<'a, Option<Arc<Session>>> {
        Box::pin(async { None })
    }
    /// A session of its own (for exports).
    fn separate<'a>(&'a self, id: &'a ConnectionId) -> BoxFuture<'a, Result<Session, String>>;
    /// # Errors
    ///
    /// The connection does not exist or its config is invalid.
    fn dialect(&self, id: &ConnectionId) -> Result<Dialect, String>;
    /// What to do with writes without `WHERE`.
    ///
    /// # Errors
    ///
    /// The connection does not exist or its config is invalid.
    fn unfiltered_writes(&self, _id: &ConnectionId) -> Result<UnfilteredWrites, String> {
        Ok(UnfilteredWrites::default())
    }
    /// Everything that decides what the connection points at, as text to
    /// compare (its config and the active database).
    fn target(&self, id: &ConnectionId) -> String {
        id.to_string()
    }
    /// The connection's name for users (its id when it has none).
    fn label(&self, id: &ConnectionId) -> String {
        id.to_string()
    }
    /// Database name or file to show alongside a history entry.
    fn history_database(&self, id: &ConnectionId) -> Option<String> {
        self.database(id)
    }
    /// The database the connection's session uses (PostgreSQL; `None` for
    /// SQLite): the one switched to in the tree or the configured one.
    fn database(&self, _id: &ConnectionId) -> Option<String> {
        None
    }
}

impl Sessions for Connections {
    fn session<'a>(&'a self, id: &'a ConnectionId) -> BoxFuture<'a, Result<Arc<Session>, String>> {
        Box::pin(Connections::session(self, id.as_str()))
    }

    fn background_session<'a>(
        &'a self,
        id: &'a ConnectionId,
    ) -> BoxFuture<'a, Result<Option<Arc<Session>>, String>> {
        Box::pin(Connections::background_session(self, id.as_str()))
    }

    fn existing_session<'a>(&'a self, id: &'a ConnectionId) -> BoxFuture<'a, Option<Arc<Session>>> {
        Box::pin(Connections::existing_session(self, id))
    }

    fn separate<'a>(&'a self, id: &'a ConnectionId) -> BoxFuture<'a, Result<Session, String>> {
        Box::pin(self.connect_separate(id))
    }

    fn dialect(&self, id: &ConnectionId) -> Result<Dialect, String> {
        let config = self
            .store()
            .load(id)
            .map_err(|e| format!("connection {id}: {e}"))?;
        Ok(match config.engine {
            Engine::Postgres(_) => Dialect::Postgres,
            Engine::Mysql(_) => Dialect::Mysql,
            Engine::Sqlite(_) => Dialect::Sqlite,
        })
    }

    fn unfiltered_writes(&self, id: &ConnectionId) -> Result<UnfilteredWrites, String> {
        self.store()
            .load(id)
            .map(|config| config.unfiltered_writes)
            .map_err(|e| format!("connection {id}: {e}"))
    }

    fn target(&self, id: &ConnectionId) -> String {
        let config = self.store().load(id).ok();
        format!("{config:?} {:?}", self.active_database(id))
    }

    fn label(&self, id: &ConnectionId) -> String {
        self.store()
            .load(id)
            .ok()
            .and_then(|config| config.name)
            .unwrap_or_else(|| id.to_string())
    }

    fn history_database(&self, id: &ConnectionId) -> Option<String> {
        match self.store().load(id).ok()?.engine {
            Engine::Postgres(_) => self.active_database(id),
            Engine::Mysql(_) => None, // The execution session tracks USE.
            Engine::Sqlite(config) => Some(config.path),
        }
    }

    fn database(&self, id: &ConnectionId) -> Option<String> {
        self.active_database(id)
    }
}

struct Running {
    /// A plan on a separate session leaves other buffers free to page.
    separate: bool,
    cancelled: Arc<AtomicBool>,
    /// `None` while the session is still being connected (a cancel then only
    /// sets `cancelled`, which the run checks once connected).
    canceller: Option<Canceller>,
}

type RunningMap = Arc<Mutex<HashMap<ConnectionId, Running>>>;

/// A connection's `running` entry, removed when this is dropped: also when the
/// future holding it is dropped before it finishes (the language server aborts
/// requests on exit), so the connection is never left busy. It removes only its
/// own entry (same `cancelled` flag), never a later one.
struct RunningGuard {
    running: RunningMap,
    connection: ConnectionId,
    cancelled: Arc<AtomicBool>,
}

impl RunningGuard {
    /// The session is connected: cancels can reach what runs on it now.
    fn arm(&self, session: &Session) {
        self.set_canceller(Some(session.canceller()));
    }

    fn set_canceller(&self, canceller: Option<Canceller>) {
        if let Some(entry) = lock(&self.running)
            .get_mut(&self.connection)
            .filter(|r| Arc::ptr_eq(&r.cancelled, &self.cancelled))
        {
            entry.canceller = canceller;
        }
    }
}

/// Where the run with a given cancel flag is.
enum RunPhase {
    Over,
    Connecting,
    Executing(Canceller),
}

/// The phase of the run whose flag is `flag` (a later run on the connection
/// does not count).
fn phase(running: &RunningMap, connection: &ConnectionId, flag: &Arc<AtomicBool>) -> RunPhase {
    match lock(running)
        .get(connection)
        .filter(|r| Arc::ptr_eq(&r.cancelled, flag))
    {
        None => RunPhase::Over,
        Some(Running {
            canceller: None, ..
        }) => RunPhase::Connecting,
        Some(Running {
            canceller: Some(canceller),
            ..
        }) => RunPhase::Executing(canceller.clone()),
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        let mut running = lock(&self.running);
        if running
            .get(&self.connection)
            .is_some_and(|r| Arc::ptr_eq(&r.cancelled, &self.cancelled))
        {
            running.remove(&self.connection);
        }
    }
}

/// A result that can still fetch rows.
struct OpenResult {
    path: Option<PathBuf>,
    id: u64,
    /// Last time it was created or fetched from.
    touched: Instant,
}

type OpenResults = Arc<Mutex<HashMap<ConnectionId, OpenResult>>>;

/// Runs SQL; implements the language server's [`Executor`].
pub struct Execution {
    history: Option<History>,
    sessions: Arc<dyn Sessions>,
    events: EventSink,
    page_size: usize,
    /// Open results unused for this long are closed; `None` keeps them.
    idle_timeout: Option<Duration>,
    next_id: AtomicU64,
    running: RunningMap,
    /// The result of each connection that can still fetch rows.
    open_results: OpenResults,
    /// When checking SQL last failed to reach a connection.
    check_failures: Mutex<HashMap<ConnectionId, Instant>>,
    /// Schema catalogs, loaded once per connection (shared by concurrent requests).
    catalogs: Mutex<HashMap<ConnectionId, Arc<tokio::sync::OnceCell<Arc<Catalog>>>>>,
    reveal: RevealSink,
    /// The statements of recent runs (the last one per buffer), by run id.
    held: Mutex<HashMap<u64, HeldRun>>,
    /// Auto-commit and transaction state per connection (see the `transactions` module).
    transactions: Mutex<HashMap<ConnectionId, transactions::Flags>>,
    unfiltered: unfiltered::Confirmations,
    session_events: SessionSink,
    /// Edits shown in Neovim, waiting to be applied or aborted (one at a time).
    pending_edits: Mutex<Option<edits::PendingEdits>>,
    /// The `Arc` this lives in (see [`Execution::shared`]), for work that runs
    /// in its own task.
    me: std::sync::Weak<Execution>,
}

/// A table or view to show in the connection tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct RevealTarget {
    pub connection_id: String,
    /// The connection's active database (PostgreSQL), the tree level above
    /// the schemas; `None` for SQLite.
    pub database: Option<String>,
    pub schema: String,
    pub relation: String,
    pub kind: querymoon_db::driver::RelationKind,
}

/// Tauri event carrying a [`RevealTarget`].
pub const REVEAL_EVENT: &str = "tree-reveal";

/// Receives reveal requests (the Tauri glue forwards them to the webview).
pub type RevealSink = Arc<dyn Fn(RevealTarget) + Send + Sync>;

/// Commands whose statements may change the schema; a run containing one makes
/// the connection's catalog reload.
const SCHEMA_COMMANDS: &[&str] = &[
    "CREATE", "ALTER", "DROP", "COMMENT", "RENAME", "ATTACH", "DETACH",
];

/// After a connection could not be reached for checking, wait this long before
/// trying again (typing must not cause a connect attempt per keystroke).
const CHECK_RETRY: Duration = Duration::from_secs(30);

/// How often a cancel is repeated while the run has not stopped (a cancel that
/// lands between two statements finds nothing to stop).
const CANCEL_RETRY: Duration = Duration::from_millis(200);
/// How long a cancel keeps being repeated.
const CANCEL_PERSIST: Duration = Duration::from_secs(10);

impl Execution {
    /// Marks a connection busy until the returned guard is dropped; `None` when
    /// a query already runs on it. Claimed before connecting, so a cancel during
    /// the connect is seen; [`RunningGuard::arm`] it once the session is there.
    fn claim(
        &self,
        connection: &ConnectionId,
        cancelled: &Arc<AtomicBool>,
    ) -> Option<RunningGuard> {
        self.claim_session(connection, cancelled, false)
    }

    // Publish the session choice atomically with the claim. Even a transient
    // busy error makes the results panel give up paging a different buffer.
    fn claim_session(
        &self,
        connection: &ConnectionId,
        cancelled: &Arc<AtomicBool>,
        separate: bool,
    ) -> Option<RunningGuard> {
        let mut running = lock(&self.running);
        if running.contains_key(connection) {
            return None;
        }
        running.insert(
            connection.clone(),
            Running {
                separate,
                cancelled: Arc::clone(cancelled),
                canceller: None,
            },
        );
        Some(RunningGuard {
            running: Arc::clone(&self.running),
            connection: connection.clone(),
            cancelled: Arc::clone(cancelled),
        })
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// "1 min", "90 s".
fn describe(timeout: Duration) -> String {
    let secs = timeout.as_secs();
    if secs >= 60 && secs.is_multiple_of(60) {
        format!("{} min", secs / 60)
    } else if secs > 0 {
        format!("{secs} s")
    } else {
        format!("{} ms", timeout.as_millis())
    }
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl Execution {
    #[must_use]
    pub fn new(
        sessions: Arc<dyn Sessions>,
        events: EventSink,
        page_size: usize,
        idle_timeout: Option<Duration>,
    ) -> Self {
        Self {
            history: None,
            sessions,
            events,
            page_size,
            idle_timeout,
            next_id: AtomicU64::new(1),
            running: Arc::default(),
            open_results: Arc::default(),
            check_failures: Mutex::default(),
            catalogs: Mutex::default(),
            reveal: Arc::new(|_| {}),
            held: Mutex::default(),
            transactions: Mutex::default(),
            unfiltered: unfiltered::Confirmations::default(),
            session_events: Arc::new(|_| {}),
            pending_edits: Mutex::default(),
            me: std::sync::Weak::new(),
        }
    }

    pub(crate) fn with_history(mut self, history: Option<History>) -> Self {
        self.history = history;
        self
    }

    /// Puts the execution in the `Arc` it is used from; commit, rollback and
    /// applying edits run in tasks of their own that hold it.
    #[must_use]
    pub fn shared(self) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            ..self
        })
    }

    /// Runs `work` in a task of its own, so it finishes even when the caller is
    /// dropped (the language server aborts its requests on exit): a commit or
    /// an apply must not be cut off after it started.
    async fn to_completion<T, F>(&self, work: impl FnOnce(Arc<Self>) -> F) -> Result<T, String>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let me = self
            .me
            .upgrade()
            .expect("an Execution is created with `shared`");
        tokio::spawn(work(me))
            .await
            .map_err(|err| format!("stopped unexpectedly: {err}"))?
    }

    /// Keeps a run's statements; the buffer's previous run is forgotten.
    fn hold(&self, run_id: u64, path: Option<PathBuf>, statements: Vec<HeldStatement>) {
        let mut held = lock(&self.held);
        held.retain(|_, run| run.path != path);
        while held.len() >= MAX_HELD_RUNS {
            let Some(oldest) = held.keys().min().copied() else {
                break;
            };
            held.remove(&oldest);
        }
        held.insert(run_id, HeldRun { path, statements });
    }

    /// Keeps the statements of a run request; returns per statement whether it
    /// only reads.
    fn hold_request(&self, run_id: u64, request: &RunRequest, dialect: Dialect) -> Vec<bool> {
        let read_only: Vec<bool> = request
            .statements
            .iter()
            .map(|sql| querymoon_db::split::read_only(sql, dialect))
            .collect();
        self.hold(
            run_id,
            request.path.clone(),
            request
                .statements
                .iter()
                .zip(&read_only)
                .map(|(sql, &read_only)| HeldStatement {
                    connection: request.connection.clone(),
                    sql: sql.clone(),
                    read_only,
                    sort: None,
                    columns: Vec::new(),
                    target: None,
                })
                .collect(),
        );
        read_only
    }

    /// A statement of a run, if the run is still kept.
    ///
    /// # Errors
    ///
    /// The run is gone (its buffer ran again) or has no such statement.
    pub fn statement(&self, run_id: u64, index: usize) -> Result<HeldStatement, String> {
        lock(&self.held)
            .get(&run_id)
            .and_then(|run| run.statements.get(index))
            .cloned()
            .ok_or_else(|| {
                "This result is no longer available (its buffer ran again); run the statement again"
                    .to_owned()
            })
    }

    /// The statement to export: read-only, with its current sort applied.
    ///
    /// # Errors
    ///
    /// The run is gone, or the statement changes data.
    pub fn export_source(
        &self,
        run_id: u64,
        index: usize,
    ) -> Result<(ConnectionId, String), String> {
        let statement = self.statement(run_id, index)?;
        if !statement.read_only {
            return Err(NOT_READ_ONLY.to_owned());
        }
        Ok((statement.connection.clone(), statement.current_sql()))
    }

    /// Runs a statement of a run again, sorted (`None`: unsorted), and remembers
    /// the sort when that worked.
    ///
    /// # Errors
    ///
    /// The run is gone, the statement changes data, or running it failed.
    pub async fn sort(
        &self,
        run_id: u64,
        index: usize,
        sort: Option<Sort>,
    ) -> Result<SingleResult, String> {
        let mut statement = self.statement(run_id, index)?;
        if !statement.read_only {
            return Err(NOT_READ_ONLY.to_owned());
        }
        statement.sort = sort;
        let path = lock(&self.held)
            .get(&run_id)
            .and_then(|run| run.path.clone());
        let result = self
            .run_one(&statement.connection, &statement.current_sql(), path)
            .await?;
        if let Some(held) = lock(&self.held)
            .get_mut(&run_id)
            .and_then(|run| run.statements.get_mut(index))
        {
            held.sort = sort;
        }
        Ok(result)
    }

    /// Registers an open result and closes it once it was not used for the idle
    /// timeout (the database then frees its locks and snapshot).
    fn open_result(&self, connection: &ConnectionId, id: u64, path: Option<PathBuf>) {
        lock(&self.open_results).insert(
            connection.clone(),
            OpenResult {
                path,
                id,
                touched: Instant::now(),
            },
        );
        let Some(timeout) = self.idle_timeout else {
            return;
        };
        let open = Arc::clone(&self.open_results);
        let sessions = Arc::clone(&self.sessions);
        let events = Arc::clone(&self.events);
        let connection = connection.clone();
        tokio::spawn(async move {
            loop {
                let wait = {
                    let mut open = lock(&open);
                    let wait = match open.get(&connection) {
                        Some(result) if result.id == id => {
                            timeout.saturating_sub(result.touched.elapsed())
                        }
                        _ => return, // Read to the end, replaced or closed.
                    };
                    if wait.is_zero() {
                        open.remove(&connection);
                    }
                    wait
                };
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                    continue;
                }
                if let Ok(Some(session)) = sessions.background_session(&connection).await {
                    session.close_result().await;
                }
                events(QueryEvent::ResultClosed {
                    connection_id: connection.to_string(),
                    result_id: id,
                    message: format!(
                        "Closed after {} without scrolling; run the statement again to see more rows",
                        describe(timeout)
                    ),
                });
                return;
            }
        });
    }

    /// Forgets the connection's open result, if there is one, and tells the
    /// panel that it can fetch no more rows (its loaded rows stay).
    fn close_open_result(&self, connection: &ConnectionId, message: &str) {
        let closed = lock(&self.open_results).remove(connection);
        if let Some(result) = closed {
            self.emit(QueryEvent::ResultClosed {
                connection_id: connection.to_string(),
                result_id: result.id,
                message: message.to_owned(),
            });
        }
    }

    /// Closes the connection's open result because another statement starts on
    /// it (a session pages one result at a time).
    fn replace_open_result(&self, connection: &ConnectionId) {
        self.close_open_result(
            connection,
            &format!(
                "Closed when another statement ran on {connection}; run this statement again to see more rows"
            ),
        );
    }

    /// Marks an open result as used; false if it is not open (any more).
    fn touch(&self, connection: &ConnectionId, id: u64) -> bool {
        match lock(&self.open_results).get_mut(connection) {
            Some(result) if result.id == id => {
                result.touched = Instant::now();
                true
            }
            _ => false,
        }
    }

    /// Sets where session state changes go.
    #[must_use]
    pub fn with_session_events(mut self, sink: SessionSink) -> Self {
        self.session_events = sink;
        self
    }

    /// Sets where reveal requests go.
    #[must_use]
    pub fn with_reveal(mut self, reveal: RevealSink) -> Self {
        self.reveal = reveal;
        self
    }

    /// The connection's schema catalog, loaded on first use and cached.
    ///
    /// # Errors
    ///
    /// Connecting or loading failed (a recently failed connection is not retried).
    pub async fn catalog_of(&self, connection: &ConnectionId) -> Result<Arc<Catalog>, String> {
        if lock(&self.check_failures)
            .get(connection)
            .is_some_and(|at| at.elapsed() < CHECK_RETRY)
        {
            return Err(format!("{connection} is not reachable"));
        }
        let cell = Arc::clone(lock(&self.catalogs).entry(connection.clone()).or_default());
        cell.get_or_try_init(|| async {
            let session = self
                .sessions
                .background_session(connection)
                .await?
                .ok_or_else(|| format!("waiting for the password of {connection}"))?;
            session.catalog().await.map(Arc::new).map_err(|e| e.0)
        })
        .await
        .cloned()
    }

    /// Runs one statement outside a language-server run (the result panel re-sorts
    /// this way). Like a run: one per connection at a time, cancellable, and its
    /// result pages like any other.
    ///
    /// # Errors
    ///
    /// The connection is busy or unreachable, or the statement failed.
    async fn run_one(
        &self,
        connection: &ConnectionId,
        sql: &str,
        path: Option<PathBuf>,
    ) -> Result<SingleResult, String> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let Some(guard) = self.claim(connection, &cancelled) else {
            return Err(format!(
                "A query is already running on {connection}; cancel it first"
            ));
        };
        let session = self.sessions.session(connection).await?;
        if let Err(err) = session.prepare_execution().await {
            // A transaction lost with the connection is gone: show it.
            self.refresh_transaction(connection, &session).await;
            return Err(err.0);
        }
        guard.arm(&session);
        if cancelled.load(Ordering::SeqCst) {
            return Err("Cancelled".to_owned()); // While connecting.
        }
        self.replace_open_result(connection);
        let started = Instant::now();
        let result = session.execute(sql, self.page_size).await;
        let elapsed_ms = millis(started);
        self.refresh_transaction(connection, &session).await;
        match result {
            Ok(outcome) => {
                let more = matches!(&outcome, Outcome::Rows { page, .. } if page.more);
                let result_id = more.then(|| {
                    let id = self.id();
                    self.open_result(connection, id, path);
                    id
                });
                Ok(SingleResult {
                    outcome,
                    result_id,
                    elapsed_ms,
                })
            }
            Err(_) if cancelled.load(Ordering::SeqCst) => Err("Cancelled".to_owned()),
            Err(err) => Err(err.message),
        }
    }

    /// What the tree's search looks through in a connection: its active
    /// database and the schemas, tables and views of its catalog.
    ///
    /// # Errors
    ///
    /// As [`catalog_of`](Self::catalog_of).
    pub async fn catalog_outline(
        &self,
        connection: &ConnectionId,
    ) -> Result<crate::search::CatalogOutline, String> {
        let catalog = self.catalog_of(connection).await?;
        Ok(crate::search::outline(
            &catalog,
            self.sessions.database(connection),
        ))
    }

    /// Forgets a connection's catalog; it reloads on next use.
    pub fn refresh_catalog(&self, connection: &ConnectionId) {
        lock(&self.catalogs).remove(connection);
    }

    /// Forgets what was derived from a connection's closed session or old
    /// config: its catalog, its open result, and a failed check (so checks
    /// retry at once). Registered with [`Connections::on_closed`].
    pub fn connection_closed(&self, connection: &ConnectionId) {
        self.forget_session(connection);
        self.unfiltered.session_ended(connection);
        self.refresh_catalog(connection);
        lock(&self.check_failures).remove(connection);
        self.close_open_result(
            connection,
            "Closed with the connection; run the statement again to see more rows",
        );
    }

    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn emit(&self, event: QueryEvent) {
        (self.events)(event);
    }

    /// Fetches the next page of a result.
    ///
    /// # Errors
    ///
    /// The result is no longer open (read to the end, or another statement ran on
    /// the connection), or reading failed.
    pub async fn fetch(&self, connection: &ConnectionId, result_id: u64) -> Result<Page, String> {
        let closed =
            || "this result is closed; run the statement again to see more rows".to_owned();
        if !self.touch(connection, result_id) {
            return Err(closed());
        }
        if lock(&self.running)
            .get(connection)
            .is_some_and(|run| !run.separate)
        {
            return Err("a query is running on this connection; try again when it is done".into());
        }
        let session = self.sessions.session(connection).await?;
        let page = session.fetch(self.page_size).await.map_err(|e| e.0);
        let more = page.as_ref().is_ok_and(|p| p.more);
        if !self.touch(connection, result_id) {
            return Err(closed()); // Closed while fetching.
        }
        if !more {
            lock(&self.open_results).remove(connection);
            // A result that ended (or failed) may have changed the transaction.
            self.refresh_transaction(connection, &session).await;
        }
        page
    }

    /// Cancels the run on a connection. A run still connecting stops before its
    /// first statement; a password prompt it waits for stays open (others may
    /// share it), and once answered the run ends without sending anything. The
    /// cancel is repeated in the background until the run has stopped, so it
    /// also catches a statement that was just starting.
    pub async fn cancel_connection(&self, connection: &ConnectionId) {
        let flag = lock(&self.running).get(connection).map(|r| {
            r.cancelled.store(true, Ordering::SeqCst);
            Arc::clone(&r.cancelled)
        });
        let Some(flag) = flag else {
            return;
        };
        if let RunPhase::Executing(canceller) = phase(&self.running, connection, &flag) {
            // MySQL logs in to cancel, which may need a new token. That can take
            // a while, so the loop below sends the cancel, if the run still goes on.
            if !canceller.cancel().await && canceller.renew_token().await.is_err() {
                tracing::warn!("cannot cancel the query on {connection}: token renewal failed");
            }
        }
        let running = Arc::clone(&self.running);
        let connection = connection.clone();
        tokio::spawn(async move {
            let deadline = Instant::now() + CANCEL_PERSIST;
            while Instant::now() < deadline {
                tokio::time::sleep(CANCEL_RETRY).await;
                match phase(&running, &connection, &flag) {
                    RunPhase::Over => return,
                    RunPhase::Connecting => {}
                    RunPhase::Executing(canceller) => {
                        canceller.cancel().await;
                    }
                }
            }
        });
    }

    async fn execute_statement(
        &self,
        session: &Session,
        sql: &str,
        run_id: u64,
    ) -> Result<Outcome, ExecError> {
        let events = Arc::clone(&self.events);
        session
            .execute_reporting(
                sql,
                self.page_size,
                CellValues::Clipped,
                Some(Arc::new(move |severity, text| {
                    events(QueryEvent::DatabaseMessage {
                        run_id,
                        severity,
                        text,
                    });
                })),
            )
            .await
    }

    async fn run_statements(
        &self,
        request: &RunRequest,
        session: &Session,
        run_id: u64,
        cancelled: &AtomicBool,
        progress: &ProgressSink,
    ) -> RunOutcome {
        let database = self
            .history
            .as_ref()
            .and_then(|_| self.sessions.history_database(&request.connection));
        for (index, sql) in request.statements.iter().enumerate() {
            if cancelled.load(Ordering::SeqCst) {
                return RunOutcome::Cancelled;
            }
            let _ = progress.send(index);
            self.emit(QueryEvent::StatementStarted { run_id, index });
            self.replace_open_result(&request.connection);
            let started = Instant::now();
            let timestamp = std::time::SystemTime::now();
            let result = self.execute_statement(session, sql, run_id).await;
            let elapsed_ms = millis(started);
            let interrupted = cancelled.load(Ordering::SeqCst);
            if let Some(history) = &self.history {
                let (outcome, rows) = match &result {
                    Ok(Outcome::Done { rows_affected, .. }) => ("ok", *rows_affected),
                    Ok(Outcome::Rows { page, .. }) => (
                        "ok",
                        (!page.more).then(|| {
                            page.rows.len() as u64 + page.rows_dropped.unwrap_or_default()
                        }),
                    ),
                    Err(_) if interrupted => ("cancelled", None),
                    Err(_) => ("failed", None),
                };
                history
                    .record(
                        request.connection.clone(),
                        HistoryEntry {
                            sql: request.originals.get(index).unwrap_or(sql).clone(),
                            timestamp: timestamp
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs()
                                .try_into()
                                .unwrap_or_default(),
                            duration: elapsed_ms,
                            outcome: outcome.into(),
                            rows,
                            count: 1,
                            source: request.path.as_ref().map(|p| p.display().to_string()),
                            database: match session {
                                Session::Mysql(mysql) => mysql.execution_database(),
                                _ => database.clone(),
                            },
                        },
                    )
                    .await;
            }
            match result {
                Ok(outcome) => {
                    let more = matches!(&outcome, Outcome::Rows { page, .. } if page.more);
                    let result_id = more.then(|| {
                        let id = self.id();
                        self.open_result(&request.connection, id, request.path.clone());
                        id
                    });
                    if let Outcome::Rows { columns, .. } = &outcome {
                        self.remember_columns(run_id, index, columns);
                    }
                    self.emit(QueryEvent::StatementFinished {
                        run_id,
                        index,
                        elapsed_ms,
                        result: StatementResult::Ok { outcome, result_id },
                    });
                }
                Err(ExecError { message, position }) => {
                    if interrupted {
                        self.emit(QueryEvent::StatementFinished {
                            run_id,
                            index,
                            elapsed_ms,
                            result: StatementResult::Cancelled,
                        });
                        return RunOutcome::Cancelled;
                    }
                    self.emit(QueryEvent::StatementFinished {
                        run_id,
                        index,
                        elapsed_ms,
                        result: StatementResult::Error {
                            message: message.clone(),
                        },
                    });
                    return RunOutcome::Failed {
                        index,
                        message,
                        position,
                    };
                }
            }
        }
        RunOutcome::Completed
    }

    // A plan replaces the buffer's grid without running on its session, so
    // the driver won't automatically close the displaced cursor.
    async fn displace_grid(&self, request: &RunRequest, guard: &RunningGuard) {
        let connection = &request.connection;
        lock(&self.held).retain(|_, run| run.path != request.path);
        let displaced = {
            let mut open = lock(&self.open_results);
            if open
                .get(connection)
                .is_some_and(|result| result.path == request.path)
            {
                open.remove(connection)
            } else {
                None
            }
        };
        if let Some(result) = displaced {
            if let Some(session) = self.sessions.existing_session(connection).await {
                // Closing waits for any in-flight fetch on the grid's session.
                guard.arm(&session);
                session.close_result().await;
                guard.set_canceller(None);
                self.refresh_transaction(connection, &session).await;
            }
            self.emit(QueryEvent::ResultClosed {
                connection_id: connection.to_string(),
                result_id: result.id,
                message: "Closed when a plan replaced this result".into(),
            });
        }
    }

    async fn run_plan(
        &self,
        request: &RunRequest,
        mode: explain::Mode,
        guard: &RunningGuard,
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
        let result = async {
            let sql = &request.statements[0];
            explain::validate(
                sql,
                self.sessions
                    .dialect(&request.connection)
                    .map_err(ExecError::new)?,
                mode,
            )?;
            let session = self
                .sessions
                .separate(&request.connection)
                .await
                .map_err(ExecError::new)?;
            session.prepare_execution().await?;
            guard.arm(&session);
            if guard.cancelled.load(Ordering::SeqCst) {
                session.close().await;
                return Err(ExecError::new("Cancelled"));
            }
            explain::capture(session, sql, mode).await
        }
        .await;
        let (result, outcome, status) = match result {
            _ if guard.cancelled.load(Ordering::SeqCst) => (
                StatementResult::Cancelled,
                RunOutcome::Cancelled,
                RunStatus::Cancelled,
            ),
            Ok(plan) => (
                StatementResult::Plan { plan },
                RunOutcome::Completed,
                RunStatus::Completed,
            ),
            Err(ExecError { message, position }) => (
                StatementResult::Error {
                    message: message.clone(),
                },
                RunOutcome::Failed {
                    index: 0,
                    message,
                    position,
                },
                RunStatus::Failed,
            ),
        };
        self.emit(QueryEvent::StatementFinished {
            run_id,
            index: 0,
            elapsed_ms: millis(started),
            result,
        });
        self.emit(QueryEvent::RunFinished { run_id, status });
        outcome
    }

    async fn run_request(&self, request: RunRequest, progress: ProgressSink) -> RunOutcome {
        let connection_id = request.connection.to_string();
        let reject = |message: String| {
            self.emit(QueryEvent::RunRejected {
                path: request.path.clone(),
                connection_id: connection_id.clone(),
                message: message.clone(),
            });
            RunOutcome::Rejected(message)
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        // Busy from here on, so a cancel while connecting is not lost.
        let Some(guard) =
            self.claim_session(&request.connection, &cancelled, request.explain.is_some())
        else {
            return reject(format!(
                "A query is already running on {connection_id}; cancel it first"
            ));
        };
        if let Some(mode) = request.explain {
            if request.statements.len() != 1 {
                return reject("Select exactly one statement".into());
            }
            self.displace_grid(&request, &guard).await;
            if cancelled.load(Ordering::SeqCst) {
                return RunOutcome::Cancelled;
            }
            return self.run_plan(&request, mode, &guard, &progress).await;
        }
        let session = match self.sessions.session(&request.connection).await {
            Ok(session) => session,
            Err(err) => return reject(format!("Cannot connect to {connection_id}: {err}")),
        };
        if let Err(err) = self.accept_confirmation(&request) {
            return reject(err);
        }
        // Open the execution connection first, so cancelling can reach it at once.
        let prepared = session.prepare_execution().await;
        guard.arm(&session);
        if cancelled.load(Ordering::SeqCst) {
            // Cancelled while connecting: nothing ran.
            if prepared.is_err() {
                self.refresh_transaction(&request.connection, &session)
                    .await;
            }
            return RunOutcome::Cancelled;
        }
        if self.typed_rollback_of_lost(&request, &session).await {
            drop(guard); // Ending the transaction claims the connection itself.
            return self.roll_back_lost(&request, &session, &progress).await;
        }
        if let Err(err) = prepared {
            // A transaction lost with the connection is gone: show it.
            self.refresh_transaction(&request.connection, &session)
                .await;
            return reject(if err.0 == LOST_TRANSACTION {
                format!("{connection_id}: {}", err.0)
            } else {
                format!("Cannot connect to {connection_id}: {}", err.0)
            });
        }
        if let Err(err) = self.begin_if_manual(&request.connection, &session).await {
            drop(guard);
            self.refresh_transaction(&request.connection, &session)
                .await;
            return reject(if err == LOST_TRANSACTION {
                format!("{connection_id}: {err}")
            } else {
                format!("Cannot open a transaction on {connection_id}: {err}")
            });
        }
        let run_id = self.id();
        let dialect = session.dialect();
        let read_only = self.hold_request(run_id, &request, dialect);
        self.emit(QueryEvent::RunStarted {
            run_id,
            path: request.path.clone(),
            connection_id,
            statements: request.statements.clone(),
            read_only,
        });
        let outcome = self
            .run_statements(&request, &session, run_id, &cancelled, &progress)
            .await;
        drop(guard);
        self.refresh_transaction(&request.connection, &session)
            .await;
        if request
            .statements
            .iter()
            .any(|sql| SCHEMA_COMMANDS.contains(&querymoon_db::driver::command_of(sql).as_str()))
        {
            self.refresh_catalog(&request.connection);
        }
        let status = match outcome {
            RunOutcome::Completed => RunStatus::Completed,
            RunOutcome::Cancelled => RunStatus::Cancelled,
            RunOutcome::Failed { .. } | RunOutcome::Rejected(_) => RunStatus::Failed,
        };
        self.emit(QueryEvent::RunFinished { run_id, status });
        outcome
    }
}

impl Execution {
    /// Checks statements on the connection's metadata session, connecting if
    /// needed. A connection that cannot be reached is reported once and retried
    /// after [`CHECK_RETRY`]. Checks never ask for a password: until one is known
    /// (a run or the tree asked for it), they quietly wait.
    async fn check_statements(
        &self,
        connection: &ConnectionId,
        statements: Vec<String>,
    ) -> Result<Vec<Option<Problem>>, CheckUnavailable> {
        let silent = CheckUnavailable { notice: None };
        if lock(&self.check_failures)
            .get(connection)
            .is_some_and(|at| at.elapsed() < CHECK_RETRY)
        {
            return Err(silent);
        }
        let session = match self.sessions.background_session(connection).await {
            Ok(Some(session)) => session,
            Ok(None) => return Err(silent),
            Err(err) => {
                let first = lock(&self.check_failures)
                    .insert(connection.clone(), Instant::now())
                    .is_none();
                return Err(CheckUnavailable {
                    notice: first.then(|| {
                        format!("SQL in {connection} files is not checked: cannot connect ({err})")
                    }),
                });
            }
        };
        let mut problems = Vec::with_capacity(statements.len());
        for sql in &statements {
            match session.check(sql).await {
                Ok(problem) => problems.push(problem),
                Err(err) => {
                    tracing::debug!(sensitive = %err, "checking SQL on {connection} failed");
                    return Err(silent);
                }
            }
        }
        lock(&self.check_failures).remove(connection);
        Ok(problems)
    }
}

impl Executor for Execution {
    fn history(
        &self,
        connection: ConnectionId,
        action: HistoryAction,
    ) -> BoxFuture<'_, Result<Vec<HistoryEntry>, String>> {
        Box::pin(async move {
            self.history
                .as_ref()
                .ok_or("Query history is disabled")?
                .query(connection, action)
                .await
        })
    }

    fn dialect(&self, connection: &ConnectionId) -> Result<Dialect, String> {
        self.sessions.dialect(connection)
    }

    fn write_check(&self, connection: &ConnectionId) -> Result<WriteCheck, String> {
        self.check_writes(connection)
    }

    fn supports_analyze<'a>(&'a self, connection: &'a ConnectionId) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            match self.sessions.dialect(connection) {
                Ok(Dialect::Postgres) => true,
                // Only an open session's version (read when it connected) is
                // checked: the menu never waits for a connection. Unknown means
                // offered; the command itself rejects servers that are too old.
                Ok(Dialect::Mysql) => match self.sessions.existing_session(connection).await {
                    Some(session) => explain::supports_analyze(&session).await,
                    None => true,
                },
                _ => false,
            }
        })
    }

    fn run(&self, request: RunRequest, progress: ProgressSink) -> BoxFuture<'_, RunOutcome> {
        Box::pin(self.run_request(request, progress))
    }

    fn cancel(&self, connection: &ConnectionId) -> BoxFuture<'_, ()> {
        let connection = connection.clone();
        Box::pin(async move { self.cancel_connection(&connection).await })
    }

    fn check(
        &self,
        connection: &ConnectionId,
        statements: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<Option<Problem>>, CheckUnavailable>> {
        let connection = connection.clone();
        Box::pin(async move { self.check_statements(&connection, statements).await })
    }

    fn transaction(
        &self,
        connection: &ConnectionId,
        action: TransactionAction,
    ) -> BoxFuture<'_, Result<String, String>> {
        self.transaction_action(connection, action)
    }

    fn apply_edits(&self, id: u64) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(self.apply_edits(id))
    }

    fn abort_edits(&self, id: u64) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move { self.abort_edits(id) })
    }

    fn catalog(&self, connection: &ConnectionId) -> BoxFuture<'_, Result<Arc<Catalog>, String>> {
        let connection = connection.clone();
        Box::pin(async move { self.catalog_of(&connection).await })
    }

    fn reveal(&self, connection: &ConnectionId, schema: &str, relation: &str) {
        // The kind decides the tree group; the catalog is loaded when this is asked.
        let kind = lock(&self.catalogs)
            .get(connection)
            .and_then(|cell| cell.get().cloned())
            .and_then(|catalog| {
                catalog
                    .relation(Some(schema), relation)
                    .map(|(_, r)| r.kind)
            })
            .unwrap_or(querymoon_db::driver::RelationKind::Table);
        (self.reveal)(RevealTarget {
            connection_id: connection.to_string(),
            database: self.sessions.database(connection),
            schema: schema.to_owned(),
            relation: relation.to_owned(),
            kind,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_db::driver::{ConnectTarget, TransactionState};
    use std::time::Duration;

    /// SQLite sessions for any connection id; ids starting with `down` fail,
    /// ids starting with `locked` have no password yet for background work,
    /// ids starting with `slow` connect only once `connect` lets them.
    struct SqliteSessions {
        path: PathBuf,
        session: tokio::sync::OnceCell<Arc<Session>>,
        connect: Arc<SlowConnect>,
    }

    /// Holds connects of `slow` ids until released.
    struct SlowConnect {
        waiting: std::sync::atomic::AtomicUsize,
        gate: tokio::sync::Semaphore,
    }

    impl Default for SlowConnect {
        fn default() -> Self {
            Self {
                waiting: std::sync::atomic::AtomicUsize::new(0),
                gate: tokio::sync::Semaphore::new(0),
            }
        }
    }

    impl Sessions for SqliteSessions {
        fn existing_session<'a>(
            &'a self,
            _: &'a ConnectionId,
        ) -> BoxFuture<'a, Option<Arc<Session>>> {
            Box::pin(async { self.session.get().cloned() })
        }

        fn background_session<'a>(
            &'a self,
            id: &'a ConnectionId,
        ) -> BoxFuture<'a, Result<Option<Arc<Session>>, String>> {
            Box::pin(async move {
                if id.as_str().starts_with("locked") {
                    return Ok(None);
                }
                self.session(id).await.map(Some)
            })
        }

        fn session<'a>(
            &'a self,
            id: &'a ConnectionId,
        ) -> BoxFuture<'a, Result<Arc<Session>, String>> {
            Box::pin(async move {
                if id.as_str().starts_with("down") {
                    return Err("connection refused".into());
                }
                if id.as_str().starts_with("slow") {
                    self.connect.waiting.fetch_add(1, Ordering::SeqCst);
                    self.connect.gate.acquire().await.unwrap().forget();
                }
                self.session
                    .get_or_try_init(|| async {
                        Session::connect(&ConnectTarget::Sqlite {
                            path: self.path.clone(),
                        })
                        .await
                        .map(Arc::new)
                        .map_err(|e| e.message)
                    })
                    .await
                    .cloned()
            })
        }

        fn separate<'a>(&'a self, id: &'a ConnectionId) -> BoxFuture<'a, Result<Session, String>> {
            Box::pin(async move {
                if id.as_str().starts_with("down") {
                    return Err("connection refused".into());
                }
                if id.as_str() == "plan-gate" {
                    self.connect.waiting.fetch_add(1, Ordering::SeqCst);
                    self.connect.gate.acquire().await.unwrap().forget();
                }
                Session::connect(&ConnectTarget::Sqlite {
                    path: self.path.clone(),
                })
                .await
                .map_err(|e| e.message)
            })
        }

        fn dialect(&self, id: &ConnectionId) -> Result<Dialect, String> {
            // A MySQL connection only for what needs no server (the menu).
            Ok(if id.as_str().starts_with("mysql") {
                Dialect::Mysql
            } else {
                Dialect::Sqlite
            })
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        execution: Arc<Execution>,
        events: Arc<Mutex<Vec<QueryEvent>>>,
        states: Arc<Mutex<Vec<SessionState>>>,
        connect: Arc<SlowConnect>,
    }

    fn fixture(page_size: usize) -> Fixture {
        fixture_with(page_size, None)
    }

    fn fixture_with(page_size: usize, idle_timeout: Option<Duration>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.db");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "create table n (v integer);
                 with recursive s(v) as (select 1 union all select v + 1 from s where v < 25)
                 insert into n select v from s;",
            )
            .unwrap();
        let events: Arc<Mutex<Vec<QueryEvent>>> = Arc::default();
        let record = Arc::clone(&events);
        let states: Arc<Mutex<Vec<SessionState>>> = Arc::default();
        let record_state = Arc::clone(&states);
        let connect: Arc<SlowConnect> = Arc::default();
        let execution = Execution::new(
            Arc::new(SqliteSessions {
                path,
                session: tokio::sync::OnceCell::new(),
                connect: Arc::clone(&connect),
            }),
            Arc::new(move |e| record.lock().unwrap().push(e)),
            page_size,
            idle_timeout,
        )
        .with_history(History::new(
            dir.path(),
            dir.path(),
            &crate::config::HistoryConfig::default(),
        ))
        .with_session_events(Arc::new(move |s| record_state.lock().unwrap().push(s)))
        .shared();
        Fixture {
            dir,
            execution,
            events,
            states,
            connect,
        }
    }

    fn id(s: &str) -> ConnectionId {
        ConnectionId::new(s).unwrap()
    }

    fn request(connection: &str, statements: &[&str]) -> RunRequest {
        RunRequest {
            confirmed: None,
            originals: vec![],
            explain: None,
            uri: "file:///w/q.sql".into(),
            path: Some("/w/q.sql".into()),
            connection: id(connection),
            statements: statements.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn sink() -> (ProgressSink, tokio::sync::mpsc::UnboundedReceiver<usize>) {
        tokio::sync::mpsc::unbounded_channel()
    }

    #[tokio::test]
    async fn offering_analyze_never_connects() {
        let f = fixture(1);
        let id = |s| ConnectionId::new(s).unwrap();
        assert!(!f.execution.supports_analyze(&id("db")).await);
        // MySQL without an open session: offered (the command checks the
        // version), and nothing connected for the menu.
        // (Connecting would have produced this fake's SQLite session: not offered.)
        assert!(f.execution.supports_analyze(&id("mysql")).await);
    }

    #[tokio::test]
    async fn plans_preserve_the_transaction_and_reject_invalid_requests() {
        use querymoon_db::driver::TransactionState;
        let f = fixture(1);
        let run = async |sql: &[&str], mode| {
            let mut req = request("db", sql);
            req.explain = mode;
            f.execution.run(req, sink().0).await
        };
        let estimate = Some(explain::Mode::Estimate);
        assert_eq!(
            run(&["begin", "delete from n"], None).await,
            RunOutcome::Completed
        );
        assert_eq!(
            run(&["select * from n"], estimate).await,
            RunOutcome::Completed
        );
        assert!(matches!(
            run(&["select * frm n"], estimate).await,
            RunOutcome::Failed {
                position: Some(9),
                ..
            }
        ));
        assert!(matches!(
            run(&["select 1", "select 2"], estimate).await,
            RunOutcome::Rejected(_)
        ));
        assert!(
            matches!(run(&["select 1"],Some(explain::Mode::Analyze)).await,RunOutcome::Failed{message,..} if message.contains("SQLite"))
        );
        let session = f.execution.sessions.session(&id("db")).await.unwrap();
        assert_eq!(
            session.transaction_state().await.unwrap(),
            TransactionState::Active
        );
        assert!(
            matches!(session.execute("select count(*) from n",1).await.unwrap(),Outcome::Rows{page,..} if page.rows[0][0].as_deref()==Some("0"))
        );
        session.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn history_over_the_neovim_socket() {
        let f = fixture(10);
        let work = f.dir.path();
        let sql = work.join("connections/db/sql");
        std::fs::create_dir_all(&sql).unwrap();
        std::fs::write(sql.join("q.sql"), "-- comment\nselect  1\n  as needle;\n").unwrap();
        querymoon_nvim::runtime::write(&work.join("runtime")).unwrap();
        let context =
            querymoon_lsp::Context::new(querymoon_lsp::Documents::new(work), f.execution.clone());
        let _socket =
            querymoon_lsp::socket::LspSocket::bind(&work.join("lsp.sock"), context).unwrap();
        // A \r at the end of a line in a string is not part of a line ending (#265).
        let mut stored = request("db", &["select 'a\r\nb' as old"]);
        stored
            .originals
            .push("-- stored\nselect 'a\r\nb' as old;".into());
        assert_eq!(
            f.execution.run(stored, sink().0).await,
            RunOutcome::Completed
        );
        std::fs::write(
            work.join("history.lua"),
            include_str!("execution/history_test.lua"),
        )
        .unwrap();
        let mut cmd = std::process::Command::new("nvim");
        cmd.current_dir(work)
            .env("HOME", work)
            .env("XDG_STATE_HOME", work)
            .env("XDG_CACHE_HOME", work)
            .args([
                "--headless",
                "-u",
                "NONE",
                "-i",
                "NONE",
                "-l",
                "history.lua",
            ]);
        let output = tokio::task::spawn_blocking(move || cmd.output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            f.execution
                .history(id("db"), HistoryAction::All)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn history_records_only_attempted_statements_and_survives_restart() {
        let f = fixture(2);
        let sql = "-- test\nselect  1\n as needle;";
        for _ in 0..2 {
            let mut req = request(
                "db",
                &[
                    "select  1\n as needle",
                    "select * from n",
                    "select * frm n",
                    "select 3",
                ],
            );
            req.originals.push(sql.into());
            assert!(matches!(
                f.execution.run(req, sink().0).await,
                RunOutcome::Failed { index: 2, .. }
            ));
        }
        let history = History::new(
            f.dir.path(),
            f.dir.path(),
            &crate::config::HistoryConfig::default(),
        )
        .unwrap();
        let list = history.query(id("db"), HistoryAction::List).await.unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].outcome, "failed");
        assert_eq!(list[1].rows, None);
        assert_eq!(list[2].rows, Some(1));
        assert_eq!(list[2].count, 2);
        assert_eq!(list[2].sql, sql);
        assert_eq!(list[2].source.as_deref(), Some("/w/q.sql"));
        let all = f
            .execution
            .history(id("db"), HistoryAction::All)
            .await
            .unwrap();
        assert_eq!(all.len(), 6);
        assert_eq!(all[5].sql, sql);
        assert_eq!(all[2].sql, sql);
    }

    #[tokio::test]
    async fn inaccessible_history_does_not_stop_execution() {
        let f = fixture(2);
        std::fs::create_dir(f.dir.path().join("history.sqlite")).unwrap();
        assert_eq!(
            f.execution
                .run(request("db", &["select 1", "select 2"]), sink().0)
                .await,
            RunOutcome::Completed
        );
        assert!(
            f.execution
                .history(id("db"), HistoryAction::List)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn runs_statements_and_reports_events() {
        let f = fixture(10);
        let (progress, mut started) = sink();
        let outcome = f
            .execution
            .run(
                request(
                    "db",
                    &["select count(*) from n", "delete from n where v > 20"],
                ),
                progress,
            )
            .await;
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(started.recv().await, Some(0));
        assert_eq!(started.recv().await, Some(1));
        let events = f.events.lock().unwrap().clone();
        assert_eq!(events.len(), 6, "{events:#?}");
        let QueryEvent::RunStarted {
            run_id,
            path,
            connection_id,
            statements,
            read_only,
        } = &events[0]
        else {
            panic!("{:?}", events[0]);
        };
        assert_eq!(read_only, &[true, false]);
        assert_eq!(path.as_deref(), Some(std::path::Path::new("/w/q.sql")));
        assert_eq!(connection_id, "db");
        assert_eq!(statements.len(), 2);
        assert_eq!(
            events[1],
            QueryEvent::StatementStarted {
                run_id: *run_id,
                index: 0
            }
        );
        let QueryEvent::StatementFinished { result, .. } = &events[2] else {
            panic!("{:?}", events[2]);
        };
        let StatementResult::Ok { outcome, result_id } = result else {
            panic!("{result:?}");
        };
        assert_eq!(*result_id, None, "everything fit in one page");
        let Outcome::Rows { page, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(page.rows, [[Some("25".to_owned())]]);
        let QueryEvent::StatementFinished { result, .. } = &events[4] else {
            panic!("{:?}", events[4]);
        };
        assert_eq!(
            *result,
            StatementResult::Ok {
                outcome: Outcome::Done {
                    command: "DELETE".into(),
                    rows_affected: Some(5)
                },
                result_id: None
            }
        );
        assert_eq!(
            events[5],
            QueryEvent::RunFinished {
                run_id: *run_id,
                status: RunStatus::Completed
            }
        );
    }

    #[tokio::test]
    async fn stops_at_the_first_failure() {
        let f = fixture(10);
        let (progress, _) = sink();
        let outcome = f
            .execution
            .run(
                request("db", &["select 1", "select * frm n", "select 3"]),
                progress,
            )
            .await;
        let RunOutcome::Failed {
            index,
            message,
            position,
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        assert_eq!(index, 1);
        assert!(message.contains("syntax error"), "{message}");
        assert_eq!(position, Some(9));
        let events = f.events.lock().unwrap().clone();
        assert!(matches!(
            events.last(),
            Some(QueryEvent::RunFinished {
                status: RunStatus::Failed,
                ..
            })
        ));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, QueryEvent::StatementStarted { index: 2, .. })),
            "the third statement did not run"
        );
    }

    #[tokio::test]
    async fn pages_through_open_results() {
        let f = fixture(10);
        let (progress, _) = sink();
        f.execution
            .run(request("db", &["select v from n order by v"]), progress)
            .await;
        let result_id = f
            .events
            .lock()
            .unwrap()
            .iter()
            .find_map(|e| match e {
                QueryEvent::StatementFinished {
                    result: StatementResult::Ok { result_id, .. },
                    ..
                } => *result_id,
                _ => None,
            })
            .expect("an open result");
        let db = id("db");
        assert!(f.execution.fetch(&db, result_id + 100).await.is_err());
        let second = f.execution.fetch(&db, result_id).await.unwrap();
        assert_eq!(second.rows[0], [Some("11".to_owned())]);
        assert!(second.more);
        let third = f.execution.fetch(&db, result_id).await.unwrap();
        assert_eq!(third.rows.len(), 5);
        assert!(!third.more);
        let err = f.execution.fetch(&db, result_id).await.unwrap_err();
        assert!(err.contains("closed"), "{err}");
    }

    #[tokio::test]
    async fn plans_close_only_the_displaced_grid_even_without_idle_timeout() {
        for sorted in [false, true] {
            let f = fixture_with(5, None);
            let db = id("db");
            let run = request("db", &["select v from n"]);
            f.execution.run(run, sink().0).await;
            let run_id = *lock(&f.execution.held).keys().next().unwrap();
            let result_id = if sorted {
                f.execution
                    .sort(run_id, 0, None)
                    .await
                    .unwrap()
                    .result_id
                    .unwrap()
            } else {
                open_result_id(&lock(&f.events))
            };
            let mut plan = request("db", &["select 1"]);
            plan.explain = Some(explain::Mode::Estimate);
            let mut other = plan.clone();
            other.path = Some("/w/other.sql".into());
            assert_eq!(
                f.execution.run(other, sink().0).await,
                RunOutcome::Completed
            );
            assert!(f.execution.fetch(&db, result_id).await.unwrap().more);
            assert_eq!(f.execution.run(plan, sink().0).await, RunOutcome::Completed);
            assert!(f.execution.statement(run_id, 0).is_err());
            assert!(f.execution.fetch(&db, result_id).await.is_err());
            let session = f.execution.sessions.session(&db).await.unwrap();
            assert!(session.fetch(5).await.is_err());
            assert_eq!(
                closed_results(&lock(&f.events)).last().unwrap().0,
                result_id
            );
        }
    }

    #[tokio::test]
    async fn cancelling_a_plan_interrupts_the_displaced_fetch() {
        let f = fixture(1);
        let db = id("plan-gate");
        // SQLite reads one row ahead. Only the next page needs the slow third row.
        let sql = "select 1 union all select 2 union all select (with recursive \
                   s(v) as (select 1 union all select v + 1 from s where v < 100000000) \
                   select count(*) from s)";
        f.execution
            .run(request("plan-gate", &[sql]), sink().0)
            .await;
        let result_id = open_result_id(&lock(&f.events));
        let mut plan = request("plan-gate", &["select 1"]);
        plan.explain = Some(explain::Mode::Estimate);
        let (page, outcome, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                biased;
                f.execution.fetch(&db, result_id),
                f.execution.run(plan, sink().0),
                f.execution.cancel_connection(&db),
            )
        })
        .await
        .unwrap();
        assert!(page.is_err());
        assert_eq!(outcome, RunOutcome::Cancelled);
        assert_eq!(f.connect.waiting.load(Ordering::SeqCst), 0);
        assert!(!lock(&f.execution.running).contains_key(&db));
    }

    #[tokio::test]
    async fn another_buffer_can_page_while_a_plan_connects() {
        let f = fixture(5);
        let db = id("plan-gate");
        f.execution
            .run(request("plan-gate", &["select v from n"]), sink().0)
            .await;
        let result_id = open_result_id(&lock(&f.events));
        // Immediately after the claim, before the plan has started connecting.
        let guard = f
            .execution
            .claim_session(&db, &Arc::default(), true)
            .unwrap();
        assert!(f.execution.fetch(&db, result_id).await.unwrap().more);
        drop(guard);
        let mut plan = request("plan-gate", &["select 1"]);
        plan.path = Some("/w/other.sql".into());
        plan.explain = Some(explain::Mode::Estimate);
        let execution = Arc::clone(&f.execution);
        let task = tokio::spawn(async move { execution.run(plan, sink().0).await });
        connecting(&f, 1).await;
        assert!(f.execution.fetch(&db, result_id).await.unwrap().more);
        f.connect.gate.add_permits(1);
        assert_eq!(task.await.unwrap(), RunOutcome::Completed);
    }

    #[tokio::test]
    async fn a_new_run_closes_the_open_result() {
        let f = fixture(10);
        let (progress, _) = sink();
        f.execution
            .run(request("db", &["select v from n"]), progress.clone())
            .await;
        f.execution
            .run(request("db", &["select 1"]), progress)
            .await;
        let first_result = f
            .events
            .lock()
            .unwrap()
            .iter()
            .find_map(|e| match e {
                QueryEvent::StatementFinished {
                    result: StatementResult::Ok { result_id, .. },
                    ..
                } => *result_id,
                _ => None,
            })
            .unwrap();
        assert!(f.execution.fetch(&id("db"), first_result).await.is_err());
        // The panel is told, so it stops offering more rows.
        assert_eq!(
            closed_results(&f.events.lock().unwrap()),
            vec![(first_result, "another statement".to_owned())]
        );
    }

    /// The closed results (id, message) in the events.
    fn closed_results(events: &[QueryEvent]) -> Vec<(u64, String)> {
        events
            .iter()
            .filter_map(|e| match e {
                QueryEvent::ResultClosed {
                    result_id, message, ..
                } => Some((
                    *result_id,
                    if message.contains("another statement ran on db") {
                        "another statement".to_owned()
                    } else {
                        message.clone()
                    },
                )),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn later_statements_sorts_and_closed_connections_close_open_results() {
        let f = fixture(10);
        let db = id("db");
        let (progress, _) = sink();
        // Within a run: the next statement closes the first one's result; the
        // last one stays open.
        f.execution
            .run(
                request("db", &["select v from n", "select v from n"]),
                progress,
            )
            .await;
        let ids: Vec<u64> = f
            .events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                QueryEvent::StatementFinished {
                    result: StatementResult::Ok { result_id, .. },
                    ..
                } => *result_id,
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(
            closed_results(&f.events.lock().unwrap()),
            vec![(ids[0], "another statement".to_owned())]
        );
        // A sort (a single statement) closes it too.
        let sorted = f
            .execution
            .run_one(&db, "select v from n", None)
            .await
            .unwrap()
            .result_id
            .unwrap();
        assert_eq!(
            closed_results(&f.events.lock().unwrap())[1],
            (ids[1], "another statement".to_owned())
        );
        // Closing the connection closes its open result.
        f.execution.connection_closed(&db);
        let closed = closed_results(&f.events.lock().unwrap());
        assert_eq!(closed.len(), 3);
        assert_eq!(closed[2].0, sorted);
        assert!(closed[2].1.contains("connection"), "{}", closed[2].1);
        assert!(f.execution.fetch(&db, sorted).await.is_err());
        // Nothing open: nothing to report.
        f.execution.connection_closed(&db);
        assert_eq!(closed_results(&f.events.lock().unwrap()).len(), 3);
    }

    #[tokio::test]
    async fn rejects_runs_that_cannot_start() {
        let f = fixture(10);
        let (progress, _) = sink();
        let outcome = f
            .execution
            .run(request("down", &["select 1"]), progress)
            .await;
        let RunOutcome::Rejected(message) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(message.contains("connection refused"), "{message}");
        assert!(matches!(
            f.events.lock().unwrap().as_slice(),
            [QueryEvent::RunRejected { connection_id, .. }] if connection_id == "down"
        ));
        assert_eq!(f.execution.dialect(&id("x")), Ok(Dialect::Sqlite));
    }

    #[tokio::test]
    async fn cancels_and_rejects_parallel_runs() {
        let f = fixture(10);
        let endless = "with recursive s(v) as (select 1 union all select v + 1 from s) \
                       select count(*) from s";
        let running = {
            let execution = Arc::clone(&f.execution);
            tokio::spawn(async move {
                let (progress, _) = sink();
                execution
                    .run(request("db", &[endless, "select 2"]), progress)
                    .await
            })
        };
        // Wait until it runs.
        for _ in 0..200 {
            if f.events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, QueryEvent::StatementStarted { .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (progress, _) = sink();
        let busy = f
            .execution
            .run(request("db", &["select 1"]), progress)
            .await;
        assert!(
            matches!(&busy, RunOutcome::Rejected(m) if m.contains("already running")),
            "{busy:?}"
        );
        let err = f.execution.fetch(&id("db"), 1).await.unwrap_err();
        assert!(err.contains("closed") || err.contains("running"), "{err}");
        f.execution.cancel(&id("db")).await;
        let outcome = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome, RunOutcome::Cancelled);
        let entries = f
            .execution
            .history(id("db"), HistoryAction::All)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, "cancelled");
        let events = f.events.lock().unwrap().clone();
        assert!(events.iter().any(|e| matches!(
            e,
            QueryEvent::StatementFinished {
                result: StatementResult::Cancelled,
                ..
            }
        )));
        assert!(matches!(
            events.last(),
            Some(QueryEvent::RunFinished {
                status: RunStatus::Cancelled,
                ..
            })
        ));
        // Cancelling when nothing runs is harmless, and the connection works again.
        f.execution.cancel(&id("db")).await;
        let (progress, _) = sink();
        assert_eq!(
            f.execution
                .run(request("db", &["select 1"]), progress)
                .await,
            RunOutcome::Completed
        );
    }

    /// The result id of the first statement with an open result.
    fn open_result_id(events: &[QueryEvent]) -> u64 {
        events
            .iter()
            .find_map(|e| match e {
                QueryEvent::StatementFinished {
                    result: StatementResult::Ok { result_id, .. },
                    ..
                } => *result_id,
                _ => None,
            })
            .expect("an open result")
    }

    #[tokio::test]
    async fn idle_results_are_closed() {
        let f = fixture_with(10, Some(Duration::from_millis(150)));
        let (progress, _) = sink();
        f.execution
            .run(request("db", &["select v from n order by v"]), progress)
            .await;
        let result_id = open_result_id(&f.events.lock().unwrap());
        // Fetching keeps it open past the timeout.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(f.execution.fetch(&id("db"), result_id).await.is_ok());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !f.events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, QueryEvent::ResultClosed { .. })),
            "used within the timeout"
        );
        // Then left alone: closed, with an event for the panel.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let closed = f
            .events
            .lock()
            .unwrap()
            .iter()
            .find_map(|e| match e {
                QueryEvent::ResultClosed {
                    connection_id,
                    result_id,
                    message,
                } => Some((connection_id.clone(), *result_id, message.clone())),
                _ => None,
            })
            .expect("closed after the timeout");
        assert_eq!(closed.0, "db");
        assert_eq!(closed.1, result_id);
        assert!(closed.2.contains("150 ms"), "{}", closed.2);
        let err = f.execution.fetch(&id("db"), result_id).await.unwrap_err();
        assert!(err.contains("closed"), "{err}");
    }

    #[tokio::test]
    async fn results_read_to_the_end_or_replaced_are_not_closed_later() {
        let f = fixture_with(10, Some(Duration::from_millis(100)));
        let (progress, _) = sink();
        f.execution
            .run(
                request("db", &["select v from n order by v"]),
                progress.clone(),
            )
            .await;
        f.execution
            .run(request("db", &["select 1"]), progress)
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        // Only the replacement is reported, not an idle close afterwards.
        let closed = closed_results(&f.events.lock().unwrap());
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].1, "another statement");
    }

    /// Regression: a cancel right at the start of the first run on a session used
    /// to be lost (the execution connection did not exist yet), and one landing
    /// just before a statement started found nothing to stop.
    #[tokio::test]
    async fn cancel_right_at_the_start_stops_the_run() {
        for _ in 0..5 {
            let f = fixture(10);
            let endless = "with recursive s(v) as (select 1 union all select v + 1 from s) \
                           select count(*) from s";
            let running = {
                let execution = Arc::clone(&f.execution);
                tokio::spawn(async move {
                    let (progress, _) = sink();
                    execution.run(request("db", &[endless]), progress).await
                })
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            while !f
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, QueryEvent::StatementStarted { .. }))
            {
                assert!(Instant::now() < deadline, "the statement did not start");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            f.execution.cancel(&id("db")).await;
            let outcome = tokio::time::timeout(Duration::from_secs(10), running)
                .await
                .expect("the run stops")
                .unwrap();
            assert_eq!(outcome, RunOutcome::Cancelled);
        }
    }

    /// Waits until `n` connects of `slow` ids are held.
    async fn connecting(f: &Fixture, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while f.connect.waiting.load(Ordering::SeqCst) < n {
            assert!(Instant::now() < deadline, "no connect started");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Regression (#123): a cancel while the session was still connecting found
    /// no running entry and was lost; the statements ran anyway.
    #[tokio::test]
    async fn cancel_while_connecting_runs_nothing() {
        let f = fixture(10);
        let running = {
            let execution = Arc::clone(&f.execution);
            tokio::spawn(async move {
                let (progress, _) = sink();
                execution
                    .run(request("slow", &["delete from n"]), progress)
                    .await
            })
        };
        connecting(&f, 1).await;
        // Busy while connecting: a second run is refused, not queued behind it.
        let (progress, _) = sink();
        let busy = f
            .execution
            .run(request("slow", &["select 1"]), progress)
            .await;
        assert!(
            matches!(&busy, RunOutcome::Rejected(m) if m.contains("already running")),
            "{busy:?}"
        );
        f.execution.cancel(&id("slow")).await;
        f.connect.gate.add_permits(1);
        let outcome = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("the run stops")
            .unwrap();
        assert_eq!(outcome, RunOutcome::Cancelled);
        assert!(
            !f.events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, QueryEvent::RunStarted { .. })),
            "nothing was started"
        );
        assert!(!lock(&f.execution.running).contains_key(&id("slow")));
        assert_eq!(count(&f).await, "25");

        // The same for a single statement (re-sorting).
        let single = {
            let execution = Arc::clone(&f.execution);
            tokio::spawn(async move { execution.run_one(&id("slow"), "delete from n", None).await })
        };
        connecting(&f, 2).await;
        f.execution.cancel_connection(&id("slow")).await;
        f.connect.gate.add_permits(1);
        let outcome = tokio::time::timeout(Duration::from_secs(10), single)
            .await
            .expect("the statement stops")
            .unwrap();
        assert_eq!(outcome, Err("Cancelled".to_owned()));
        assert_eq!(count(&f).await, "25");
        // Not cancelled, a run on the connection works.
        f.connect.gate.add_permits(1);
        let (progress, _) = sink();
        assert_eq!(
            f.execution
                .run(request("slow", &["select 1"]), progress)
                .await,
            RunOutcome::Completed
        );
    }

    #[tokio::test]
    async fn checks_statements_on_the_session() {
        let f = fixture(10);
        let problems = f
            .execution
            .check(
                &id("db"),
                vec![
                    "select v from n".into(),
                    "select * frm n".into(),
                    "select nope from n".into(),
                ],
            )
            .await
            .unwrap();
        assert_eq!(problems[0], None);
        assert_eq!(
            problems[1].as_ref().map(|p| p.severity),
            Some(querymoon_db::driver::Severity::Error)
        );
        assert_eq!(
            problems[2].as_ref().map(|p| p.severity),
            Some(querymoon_db::driver::Severity::Warning)
        );
    }

    #[tokio::test]
    async fn unreachable_connections_are_reported_once_and_not_hammered() {
        let f = fixture(10);
        let first = f
            .execution
            .check(&id("down"), vec!["select 1".into()])
            .await
            .unwrap_err();
        let notice = first.notice.expect("reported the first time");
        assert!(notice.contains("cannot connect"), "{notice}");
        assert!(notice.contains("connection refused"), "{notice}");
        // Within the retry interval: no new attempt, no new message.
        let again = f
            .execution
            .check(&id("down"), vec!["select 1".into()])
            .await
            .unwrap_err();
        assert_eq!(again.notice, None);
        // Other connections are not affected.
        assert!(
            f.execution
                .check(&id("db"), vec!["select 1".into()])
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn caches_catalogs_and_reloads_after_schema_changes() {
        let f = fixture(10);
        let db = id("db");
        let first = f.execution.catalog_of(&db).await.unwrap();
        assert!(first.relation(None, "n").is_some());
        let again = f.execution.catalog_of(&db).await.unwrap();
        assert!(Arc::ptr_eq(&first, &again), "cached");
        // Plain queries keep the cache; DDL drops it.
        let (progress, _) = sink();
        f.execution
            .run(request("db", &["select 1"]), progress.clone())
            .await;
        assert!(Arc::ptr_eq(
            &first,
            &f.execution.catalog_of(&db).await.unwrap()
        ));
        f.execution
            .run(request("db", &["create table fresh (x int)"]), progress)
            .await;
        let reloaded = f.execution.catalog_of(&db).await.unwrap();
        assert!(reloaded.relation(None, "fresh").is_some());
        // An explicit refresh also reloads.
        f.execution.refresh_catalog(&db);
        assert!(!Arc::ptr_eq(
            &reloaded,
            &f.execution.catalog_of(&db).await.unwrap()
        ));
        assert!(f.execution.catalog(&id("down")).await.is_err());
        let outline = f.execution.catalog_outline(&db).await.unwrap();
        assert_eq!(outline.database, None);
        assert!(
            outline.schemas[0]
                .relations
                .iter()
                .any(|r| r.name == "fresh")
        );
        assert!(f.execution.catalog_outline(&id("down")).await.is_err());
    }

    #[tokio::test]
    async fn a_closed_connection_forgets_its_catalog_and_check_failures() {
        let f = fixture(10);
        let db = id("db");
        let first = f.execution.catalog_of(&db).await.unwrap();
        f.execution.connection_closed(&db);
        assert!(!Arc::ptr_eq(
            &first,
            &f.execution.catalog_of(&db).await.unwrap()
        ));
        // An unreachable connection is not retried for a while; closing it
        // (e.g. after its config was fixed) retries at once.
        let down = id("down");
        assert!(
            f.execution
                .check(&down, vec!["select 1".into()])
                .await
                .is_err()
        );
        assert!(lock(&f.execution.check_failures).contains_key(&down));
        f.execution.connection_closed(&down);
        assert!(!lock(&f.execution.check_failures).contains_key(&down));
    }

    #[tokio::test]
    async fn checks_and_completion_wait_for_a_password() {
        let f = fixture(10);
        let locked = id("locked");
        // Quietly unavailable, and not remembered as a failure.
        let Err(unavailable) = f.execution.check(&locked, vec!["select 1".into()]).await else {
            panic!("no session without a password");
        };
        assert_eq!(unavailable.notice, None);
        assert!(!lock(&f.execution.check_failures).contains_key(&locked));
        let err = f.execution.catalog_of(&locked).await.unwrap_err();
        assert!(err.contains("waiting for the password"), "{err}");
    }

    #[tokio::test]
    async fn reveals_with_the_relation_kind() {
        let revealed: Arc<Mutex<Vec<RevealTarget>>> = Arc::default();
        let record = Arc::clone(&revealed);
        let f = fixture(10);
        let execution = Arc::try_unwrap(f.execution)
            .ok()
            .unwrap()
            .with_reveal(Arc::new(move |t| record.lock().unwrap().push(t)));
        let (progress, _) = sink();
        execution
            .run(request("db", &["create view v as select 1"]), progress)
            .await;
        execution.catalog_of(&id("db")).await.unwrap();
        execution.reveal(&id("db"), "main", "v");
        execution.reveal(&id("db"), "main", "unknown");
        let revealed = revealed.lock().unwrap().clone();
        assert_eq!(revealed[0].kind, querymoon_db::driver::RelationKind::View);
        assert_eq!(revealed[0].relation, "v");
        assert_eq!(revealed[1].kind, querymoon_db::driver::RelationKind::Table);
        assert_eq!(
            serde_json::to_value(&revealed[0]).unwrap()["connectionId"],
            "db"
        );
    }

    #[test]
    fn wraps_statements_for_sorting() {
        assert_eq!(
            sorted_sql("select a, b from t -- note", 1, true),
            "select * from (\nselect a, b from t -- note\n) as querymoon_sorted order by 2 desc"
        );
        assert!(sorted_sql("values (1)", 0, false).ends_with("order by 1 asc"));
    }

    #[tokio::test]
    async fn runs_single_statements_sorted_with_paging() {
        let f = fixture(10);
        let db = id("db");
        let sql = sorted_sql("select v, v % 3 as m from n", 0, true);
        let result = f.execution.run_one(&db, &sql, None).await.unwrap();
        let Outcome::Rows { columns, page } = &result.outcome else {
            panic!("{result:?}");
        };
        assert_eq!(columns[1].name, "m");
        assert_eq!(page.rows[0][0].as_deref(), Some("25"));
        assert_eq!(page.rows[9][0].as_deref(), Some("16"));
        let result_id = result.result_id.expect("more rows");
        let next = f.execution.fetch(&db, result_id).await.unwrap();
        assert_eq!(next.rows[0][0].as_deref(), Some("15"));
        // CTEs can be wrapped too.
        let with = sorted_sql(
            "with x as (select v from n where v < 4) select v from x",
            0,
            true,
        );
        let result = f.execution.run_one(&db, &with, None).await.unwrap();
        let Outcome::Rows { page, .. } = &result.outcome else {
            panic!("{result:?}");
        };
        assert_eq!(page.rows[0][0].as_deref(), Some("3"));
        // Errors come back as messages; nothing is left running.
        let err = f
            .execution
            .run_one(&db, "update n set v = v returning *x", None)
            .await
            .unwrap_err();
        assert!(
            err.contains("syntax error") || err.contains("near"),
            "{err}"
        );
        assert!(f.execution.run_one(&db, "select 1", None).await.is_ok());
        assert!(
            f.execution
                .run_one(&id("down"), "select 1", None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn single_runs_respect_running_queries_and_cancel() {
        let f = fixture(10);
        let endless = "with recursive s(v) as (select 1 union all select v + 1 from s) \
                       select count(*) from s";
        let running = {
            let execution = Arc::clone(&f.execution);
            tokio::spawn(async move { execution.run_one(&id("db"), endless, None).await })
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !lock(&f.execution.running).contains_key(&id("db")) {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let busy = f
            .execution
            .run_one(&id("db"), "select 1", None)
            .await
            .unwrap_err();
        assert!(busy.contains("already running"), "{busy}");
        f.execution.cancel_connection(&id("db")).await;
        let outcome = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome, Err("Cancelled".to_owned()));
    }

    fn run_started(events: &[QueryEvent]) -> (u64, Vec<bool>) {
        events
            .iter()
            .rev()
            .find_map(|e| match e {
                QueryEvent::RunStarted {
                    run_id, read_only, ..
                } => Some((*run_id, read_only.clone())),
                _ => None,
            })
            .expect("a run")
    }

    #[tokio::test]
    async fn keeps_statements_for_sorting_and_export() {
        let f = fixture(10);
        let (progress, _) = sink();
        f.execution
            .run(
                request("db", &["select v from n", "update n set v = v returning v"]),
                progress.clone(),
            )
            .await;
        let (run_id, read_only) = run_started(&f.events.lock().unwrap());
        assert_eq!(read_only, [true, false]);
        let held = f.execution.statement(run_id, 0).unwrap();
        assert_eq!(held.sql, "select v from n");
        assert_eq!(held.connection, id("db"));

        // Sorting refers to the statement and is remembered for export.
        let sort = Sort {
            column: 0,
            descending: true,
        };
        let sorted = f.execution.sort(run_id, 0, Some(sort)).await.unwrap();
        let Outcome::Rows { page, .. } = &sorted.outcome else {
            panic!("{sorted:?}");
        };
        assert_eq!(page.rows[0][0].as_deref(), Some("25"));
        let (connection, sql) = f.execution.export_source(run_id, 0).unwrap();
        assert_eq!(connection, id("db"));
        assert_eq!(sql, sorted_sql("select v from n", 0, true));
        // Unsorted again: export runs the plain statement.
        f.execution.sort(run_id, 0, None).await.unwrap();
        assert_eq!(
            f.execution.export_source(run_id, 0).unwrap().1,
            "select v from n"
        );
        // A failed sort keeps the previous one.
        f.execution.sort(run_id, 0, Some(sort)).await.unwrap();
        let bad = Sort {
            column: 5,
            descending: false,
        };
        assert!(f.execution.sort(run_id, 0, Some(bad)).await.is_err());
        assert_eq!(f.execution.statement(run_id, 0).unwrap().sort, Some(sort));

        // Data-modifying statements are neither sorted nor exported.
        assert_eq!(
            f.execution.sort(run_id, 1, None).await.unwrap_err(),
            NOT_READ_ONLY
        );
        assert_eq!(
            f.execution.export_source(run_id, 1).unwrap_err(),
            NOT_READ_ONLY
        );
        assert!(f.execution.export_source(run_id, 7).is_err());

        // Running the buffer again forgets the previous run.
        f.execution
            .run(request("db", &["select 1"]), progress)
            .await;
        let err = f.execution.export_source(run_id, 0).unwrap_err();
        assert!(err.contains("no longer available"), "{err}");
        assert!(f.execution.sort(run_id, 0, None).await.is_err());
    }

    #[tokio::test]
    async fn keeps_one_run_per_buffer_and_a_bounded_number() {
        let f = fixture(10);
        let (progress, _) = sink();
        let mut first = None;
        for i in 0..=MAX_HELD_RUNS {
            let mut req = request("db", &["select 1"]);
            req.path = Some(format!("/w/{i}.sql").into());
            f.execution.run(req, progress.clone()).await;
            first.get_or_insert(run_started(&f.events.lock().unwrap()).0);
        }
        assert_eq!(lock(&f.execution.held).len(), MAX_HELD_RUNS);
        assert!(f.execution.statement(first.unwrap(), 0).is_err());
        let (last, _) = run_started(&f.events.lock().unwrap());
        assert!(f.execution.statement(last, 0).is_ok());
    }

    async fn count(f: &Fixture) -> String {
        let result = f
            .execution
            .run_one(&id("db"), "select count(*) from n", None)
            .await
            .unwrap();
        match result.outcome {
            Outcome::Rows { page, .. } => page.rows[0][0].clone().unwrap(),
            Outcome::Done { .. } => panic!("expected rows"),
        }
    }

    fn last_open_result_id(events: &[QueryEvent]) -> u64 {
        let mut reversed: Vec<QueryEvent> = events.to_vec();
        reversed.reverse();
        open_result_id(&reversed)
    }

    fn transaction(f: &Fixture) -> TransactionState {
        f.execution.session_state(&id("db")).transaction
    }

    #[tokio::test]
    async fn auto_commit_off_opens_a_transaction_until_commit_or_rollback() {
        let f = fixture(10);
        let db = id("db");
        assert_eq!(
            f.execution.session_state(&db),
            SessionState {
                connection_id: "db".into(),
                label: "db".into(),
                database: None,
                auto_commit: true,
                transaction: TransactionState::Idle,
            }
        );
        // Nothing to end: no session is needed.
        f.execution
            .end_transaction(&db, TransactionEnd::Commit)
            .await
            .unwrap();
        let state = f.execution.set_auto_commit(&db, false);
        assert!(!state.auto_commit);
        assert_eq!(f.states.lock().unwrap().last(), Some(&state), "published");

        let (progress, _started) = sink();
        let outcome = f
            .execution
            .run(request("db", &["delete from n where v > 20"]), progress)
            .await;
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(transaction(&f), TransactionState::Active);
        assert_eq!(f.execution.open_transactions().len(), 1);
        // The next run continues the same transaction.
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["delete from n where v > 10"]), progress)
            .await;
        assert_eq!(count(&f).await, "10");
        let state = f
            .execution
            .end_transaction(&db, TransactionEnd::Rollback)
            .await
            .unwrap();
        assert_eq!(state.transaction, TransactionState::Idle);
        assert_eq!(count(&f).await, "25", "both deletes rolled back");
        assert_eq!(f.execution.open_transactions(), []);

        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["delete from n where v > 20"]), progress)
            .await;
        f.execution
            .end_transaction(&db, TransactionEnd::Commit)
            .await
            .unwrap();
        assert_eq!(transaction(&f), TransactionState::Idle);
        assert_eq!(count(&f).await, "20");
    }

    #[tokio::test]
    async fn transactions_opened_by_sql_are_seen_and_ended_by_sql() {
        let f = fixture(10);
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["begin", "delete from n"]), progress)
            .await;
        assert_eq!(transaction(&f), TransactionState::Active, "auto-commit on");
        // Switching auto-commit on (or off and on) leaves it open.
        f.execution.set_auto_commit(&id("db"), false);
        f.execution.set_auto_commit(&id("db"), true);
        assert_eq!(transaction(&f), TransactionState::Active);
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["rollback"]), progress)
            .await;
        assert_eq!(transaction(&f), TransactionState::Idle);
        assert_eq!(count(&f).await, "25");
    }

    #[tokio::test]
    async fn ending_a_transaction_closes_the_open_result_and_waits_for_runs() {
        let f = fixture(5);
        let db = id("db");
        f.execution.set_auto_commit(&db, false);
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["select v from n"]), progress)
            .await;
        let result = open_result_id(&f.events.lock().unwrap());
        assert_eq!(transaction(&f), TransactionState::Active);
        f.execution
            .end_transaction(&db, TransactionEnd::Commit)
            .await
            .unwrap();
        assert_eq!(
            closed_results(&f.events.lock().unwrap()),
            [(
                result,
                "Closed by the commit; run the statement again to see more rows".to_owned()
            )]
        );
        // A running query blocks commit and rollback.
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["delete from n where v = 1"]), progress)
            .await;
        let canceller = f.execution.sessions.session(&db).await.unwrap().canceller();
        f.execution.running.lock().unwrap().insert(
            db.clone(),
            Running {
                separate: false,
                cancelled: Arc::default(),
                canceller: Some(canceller),
            },
        );
        let err = f
            .execution
            .end_transaction(&db, TransactionEnd::Rollback)
            .await
            .unwrap_err();
        assert!(err.contains("cancel it first"), "{err}");
        f.execution.running.lock().unwrap().remove(&db);
        // A closed connection forgets its transaction and auto-commit setting.
        f.execution.connection_closed(&db);
        assert_eq!(
            f.states.lock().unwrap().last(),
            Some(&SessionState {
                connection_id: "db".into(),
                label: "db".into(),
                database: None,
                auto_commit: true,
                transaction: TransactionState::Idle,
            })
        );
    }

    #[tokio::test]
    async fn language_server_transaction_actions_report_what_happened() {
        let f = fixture(10);
        let db = id("db");
        let act = |action| f.execution.transaction(&db, action);
        assert_eq!(
            act(TransactionAction::Commit).await.unwrap(),
            "db: no open transaction"
        );
        assert_eq!(
            act(TransactionAction::ToggleAutoCommit).await.unwrap(),
            "db: auto-commit off"
        );
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["delete from n"]), progress)
            .await;
        assert_eq!(
            act(TransactionAction::Rollback).await.unwrap(),
            "db: rolled back"
        );
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["delete from n where v = 1"]), progress)
            .await;
        assert_eq!(
            act(TransactionAction::ToggleAutoCommit).await.unwrap(),
            "db: auto-commit on, transaction still open"
        );
        assert_eq!(
            act(TransactionAction::Commit).await.unwrap(),
            "db: committed"
        );
        assert_eq!(count(&f).await, "24");
        assert_eq!(
            act(TransactionAction::ToggleAutoCommit).await.unwrap(),
            "db: auto-commit off"
        );
        assert_eq!(
            act(TransactionAction::ToggleAutoCommit).await.unwrap(),
            "db: auto-commit on"
        );
    }

    #[tokio::test]
    async fn fetching_to_the_end_refreshes_the_transaction() {
        let f = fixture(10);
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["begin", "select v from n"]), progress)
            .await;
        let result = open_result_id(&f.events.lock().unwrap());
        // Ended outside the app's view (as SQL in another run would).
        f.execution
            .sessions
            .session(&id("db"))
            .await
            .unwrap()
            .execute("select 1", 1)
            .await
            .unwrap();
        assert!(f.execution.fetch(&id("db"), result).await.is_err());
        let states = f.states.lock().unwrap().len();
        let (progress, _started) = sink();
        f.execution
            .run(request("db", &["select v from n"]), progress)
            .await;
        let result = last_open_result_id(&f.events.lock().unwrap());
        f.execution.fetch(&id("db"), result).await.unwrap();
        f.execution.fetch(&id("db"), result).await.unwrap();
        assert!(f.states.lock().unwrap().len() > states + 1, "refreshed");
        assert_eq!(transaction(&f), TransactionState::Active);
    }

    #[test]
    fn session_states_serialize_for_the_frontend() {
        let json = serde_json::to_value(SessionState {
            connection_id: "c".into(),
            label: "Local".into(),
            database: Some("shop".into()),
            auto_commit: false,
            transaction: TransactionState::Failed,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "connectionId": "c",
                "label": "Local",
                "database": "shop",
                "autoCommit": false,

                "transaction": "failed"
            })
        );
        let end: TransactionEnd = serde_json::from_value(serde_json::json!("rollback")).unwrap();
        assert_eq!(end, TransactionEnd::Rollback);
    }

    #[test]
    fn describes_timeouts() {
        assert_eq!(describe(Duration::from_secs(60)), "1 min");
        assert_eq!(describe(Duration::from_secs(90)), "90 s");
        assert_eq!(describe(Duration::from_millis(150)), "150 ms");
    }

    #[test]
    fn events_serialize_for_the_frontend() {
        let event = QueryEvent::StatementFinished {
            run_id: 1,
            index: 0,
            elapsed_ms: 5,
            result: StatementResult::Ok {
                outcome: Outcome::Done {
                    command: "INSERT".into(),
                    rows_affected: Some(1),
                },
                result_id: Some(7),
            },
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "statementFinished");
        assert_eq!(json["elapsedMs"], 5);
        assert_eq!(json["result"]["type"], "ok");
        assert_eq!(json["result"]["resultId"], 7);
        assert_eq!(json["result"]["outcome"]["type"], "done");
        let rejected = serde_json::to_value(QueryEvent::RunRejected {
            path: None,
            connection_id: "c".into(),
            message: "m".into(),
        })
        .unwrap();
        assert_eq!(rejected["connectionId"], "c");
    }

    /// Runs statements on `db` and returns the run id.
    async fn run_ok(f: &Fixture, statements: &[&str]) -> u64 {
        let (progress, _) = sink();
        let outcome = f.execution.run(request("db", statements), progress).await;
        assert_eq!(outcome, RunOutcome::Completed);
        f.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                QueryEvent::RunStarted { run_id, .. } => Some(*run_id),
                _ => None,
            })
            .unwrap()
    }

    async fn people(f: &Fixture) -> u64 {
        run_ok(
            f,
            &[
                "create table people (id integer primary key, name text, age integer)",
                "insert into people values (1, 'ann', 30), (2, 'bob', null)",
            ],
        )
        .await;
        run_ok(f, &["select id, name, age from people order by id"]).await
    }

    fn change(
        row: usize,
        original: [Option<&str>; 3],
        column: usize,
        value: Option<&str>,
    ) -> RowEdit {
        RowEdit {
            row,
            original: original.iter().map(|c| c.map(str::to_owned)).collect(),
            changes: vec![crate::editing::CellChange {
                column,
                value: value.map(str::to_owned),
            }],
        }
    }

    /// Prepares edits and returns what Neovim shows for them.
    async fn preview_edits(
        f: &Fixture,
        run: u64,
        index: usize,
        edits: &[RowEdit],
    ) -> Result<EditPreview, String> {
        let id = f.execution.prepare_edits(run, index, edits).await?;
        f.execution.edit_preview(id)
    }

    async fn names(f: &Fixture) -> Vec<Option<String>> {
        let session = f.execution.sessions.session(&id("db")).await.unwrap();
        match session
            .execute("select name from people order by id", 10)
            .await
            .unwrap()
        {
            Outcome::Rows { page, .. } => page.rows.into_iter().map(|mut r| r.remove(0)).collect(),
            other @ Outcome::Done { .. } => panic!("{other:?}"),
        }
    }

    fn last_event(f: &Fixture) -> QueryEvent {
        f.events.lock().unwrap().last().cloned().unwrap()
    }

    use crate::editing::{Editability, RowEdit};
    use crate::editor::EditorStatus;

    #[tokio::test]
    async fn tells_which_results_can_be_edited() {
        let f = fixture(10);
        let run = run_ok(
            &f,
            &[
                "select v from n",
                "select rowid, v from n",
                "select v, v + 1 from n",
                "delete from n where v > 100",
                "create table z (a)",
            ],
        )
        .await;
        let editability = |index| f.execution.editability(run, index);
        let Editability::ReadOnly { reason } = editability(0).await.unwrap() else {
            panic!()
        };
        assert!(reason.contains("select its rowid"), "{reason}");
        assert_eq!(
            editability(1).await.unwrap(),
            Editability::Editable {
                table: "n".into(),
                locked: vec![Some(crate::editing::KEY_COLUMN.into()), None],
            }
        );
        let Editability::ReadOnly { reason } = editability(2).await.unwrap() else {
            panic!()
        };
        assert!(reason.contains("computed"), "{reason}");
        assert_eq!(
            editability(3).await.unwrap(),
            Editability::ReadOnly {
                reason: edits::NOT_EDITABLE_MODIFYING.into()
            }
        );
        assert!(matches!(
            editability(4).await.unwrap(),
            Editability::ReadOnly { .. }
        ));
        assert!(editability(9).await.is_err());
        // Cached: asking again does not need the database.
        assert!(matches!(
            editability(1).await.unwrap(),
            Editability::Editable { .. }
        ));
    }

    #[tokio::test]
    async fn previews_and_applies_edits_in_a_transaction_of_their_own() {
        let f = fixture(10);
        let run = people(&f).await;
        let edits = [
            change(1, [Some("2"), Some("bob"), None], 1, Some("bobby")),
            change(0, [Some("1"), Some("ann"), Some("30")], 2, Some("31")),
        ];
        let preview = preview_edits(&f, run, 0, &edits).await.unwrap();
        assert_eq!(preview.title, "2 rows of people on db");
        assert_eq!(
            preview.statements,
            [
                "update people\nset age = 31\nwhere id = 1 and age = 30;",
                "update people\nset name = 'bobby'\nwhere id = 2 and name = 'bob';",
            ]
        );
        let message = f.execution.apply_edits(preview.id).await.unwrap();
        assert_eq!(message, "db: saved 2 rows of people");
        assert_eq!(
            last_event(&f),
            QueryEvent::EditsApplied {
                id: preview.id,
                run_id: run,
                index: 0,
                committed: true,
                message,
            }
        );
        assert_eq!(names(&f).await, [Some("ann".into()), Some("bobby".into())]);
        assert_eq!(
            f.execution.session_state(&id("db")).transaction,
            TransactionState::Idle
        );
        // Applied once only.
        assert_eq!(
            f.execution.apply_edits(preview.id).await,
            Err(NOTHING_PENDING.into())
        );
    }

    #[tokio::test]
    async fn edits_rows_keyed_by_a_blob() {
        let f = fixture(10);
        run_ok(
            &f,
            &[
                "create table people (id blob primary key, name text, age integer)",
                "insert into people values (x'01ff', 'ann', 30), (x'', 'bob', null)",
            ],
        )
        .await;
        let run = run_ok(&f, &["select id, name, age from people order by id desc"]).await;
        let edits = [
            change(
                0,
                [Some("\\x01ff"), Some("ann"), Some("30")],
                1,
                Some("anna"),
            ),
            change(1, [Some("\\x"), Some("bob"), None], 1, Some("bobby")),
        ];
        let preview = preview_edits(&f, run, 0, &edits).await.unwrap();
        assert_eq!(
            preview.statements,
            [
                "update people\nset name = 'anna'\nwhere id = X'01ff' and name = 'ann';",
                "update people\nset name = 'bobby'\nwhere id = X'' and name = 'bob';",
            ]
        );
        let message = f.execution.apply_edits(preview.id).await.unwrap();
        assert_eq!(message, "db: saved 2 rows of people");
        // `names` orders by id: the empty blob first.
        assert_eq!(names(&f).await, [Some("bobby".into()), Some("anna".into())]);
        // A key too long for the grid was cut: its row cannot be identified.
        run_ok(&f, &["insert into people values (zeroblob(6000), 'cy', 1)"]).await;
        let run = run_ok(&f, &["select id, name, age from people where name = 'cy'"]).await;
        let session = f.execution.sessions.session(&id("db")).await.unwrap();
        let Outcome::Rows { page, .. } = session
            .execute("select id from people where name = 'cy'", 10)
            .await
            .unwrap()
        else {
            panic!("no rows")
        };
        let key = page.rows[0][0].clone();
        let edit = change(0, [key.as_deref(), Some("cy"), Some("1")], 1, Some("x"));
        let err = preview_edits(&f, run, 0, &[edit]).await.unwrap_err();
        assert!(err.contains("its key id is cut"), "{err}");
    }

    /// Edits column 1 of a table `t (id, v, note)` and returns `typeof(v):v` per row.
    async fn edit_untyped(f: &Fixture, edits: &[RowEdit]) -> Vec<Option<String>> {
        let run = run_ok(f, &["select id, v, note from t order by id"]).await;
        let preview = preview_edits(f, run, 0, edits).await.unwrap();
        f.execution.apply_edits(preview.id).await.unwrap();
        column(&probe(f), "select typeof(v) || ':' || v from t order by id")
    }

    #[tokio::test]
    async fn untyped_columns_keep_each_rows_own_type() {
        let f = fixture(10);
        // A column without declared type has no affinity: `5 = '5'` is false.
        // The grid's kind of `v` comes from the first row: text here.
        run_ok(
            &f,
            &[
                "create table t (id integer primary key, v, note text)",
                "insert into t values (1, 'abc', null), (2, 5, null), (3, '7', null), \
                 (4, 2.5, null)",
            ],
        )
        .await;
        let stored = edit_untyped(
            &f,
            &[
                change(0, [Some("1"), Some("abc"), None], 1, Some("9")),
                change(1, [Some("2"), Some("5"), None], 1, Some("6")),
                change(2, [Some("3"), Some("7"), None], 1, Some("8")),
                change(3, [Some("4"), Some("2.5"), None], 1, Some("3.5")),
            ],
        )
        .await;
        assert_eq!(
            stored,
            [
                Some("text:9".into()),
                Some("integer:6".into()),
                Some("text:8".into()),
                Some("real:3.5".into()),
            ]
        );
        // What the preview shows: each row matches whichever type it has.
        let run = run_ok(&f, &["select id, v, note from t order by id"]).await;
        let preview = preview_edits(
            &f,
            run,
            0,
            &[
                change(0, [Some("1"), Some("9"), None], 1, Some("10")),
                change(2, [Some("3"), Some("8"), None], 1, Some("y")),
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            preview.statements,
            [
                "update t\nset v = case typeof(v) when 'text' then '10' else 10 end\n\
                 where id = 1 and v in (9, '9');",
                "update t\nset v = 'y'\nwhere id = 3 and v in (8, '8');",
            ]
        );
        f.execution.abort_edits(preview.id).unwrap();
        // The other way round: a number first, text later.
        run_ok(
            &f,
            &[
                "delete from t",
                "insert into t values (1, 5, null), (2, '7', null), (3, 'abc', null)",
            ],
        )
        .await;
        let stored = edit_untyped(
            &f,
            &[
                change(0, [Some("1"), Some("5"), None], 1, Some("x")),
                change(1, [Some("2"), Some("7"), None], 1, Some("8")),
                change(2, [Some("3"), Some("abc"), None], 1, Some("1")),
            ],
        )
        .await;
        assert_eq!(
            stored,
            [
                Some("text:x".into()),
                Some("text:8".into()),
                Some("text:1".into()),
            ]
        );
    }

    #[tokio::test]
    async fn any_columns_of_strict_tables_keep_each_rows_own_type() {
        let f = fixture(10);
        // `ANY` in a `STRICT` table has no affinity either.
        run_ok(
            &f,
            &[
                "create table t (id integer primary key, v any, note text) strict",
                "insert into t values (1, 5, null), (2, '7', null)",
            ],
        )
        .await;
        let stored = edit_untyped(
            &f,
            &[
                change(0, [Some("1"), Some("5"), None], 1, Some("6")),
                change(1, [Some("2"), Some("7"), None], 1, Some("8")),
            ],
        )
        .await;
        assert_eq!(stored, [Some("integer:6".into()), Some("text:8".into())]);
    }

    #[tokio::test]
    async fn untyped_keys_match_either_type() {
        let f = fixture(10);
        // An untyped key, and the rowid of a table without primary key (an
        // integer, with a declared type).
        run_ok(
            &f,
            &[
                "create table u (k primary key, v, note)",
                "insert into u values ('1', 'a', null), (2, 'b', null)",
                "create table w (v, note)",
                "insert into w values ('b', null)",
            ],
        )
        .await;
        for (select, key, condition) in [
            ("select k, v, note from u order by k", "2", "k in (2, '2')"),
            ("select rowid, v, note from w", "1", "rowid = 1"),
        ] {
            let run = run_ok(&f, &[select]).await;
            let edit = change(0, [Some(key), Some("b"), None], 1, Some("c"));
            let preview = preview_edits(&f, run, 0, &[edit]).await.unwrap();
            assert!(
                preview.statements[0].contains(&format!("where {condition} and v = 'b'")),
                "{:?}",
                preview.statements
            );
            f.execution.abort_edits(preview.id).unwrap();
        }
    }

    #[tokio::test]
    async fn a_conflict_saves_nothing() {
        let f = fixture(10);
        let run = people(&f).await;
        let edits = [
            change(0, [Some("1"), Some("ann"), Some("30")], 1, Some("anna")),
            change(1, [Some("2"), Some("bob"), None], 1, Some("bobby")),
        ];
        let preview = preview_edits(&f, run, 0, &edits).await.unwrap();
        // Someone changed bob meanwhile.
        run_ok(&f, &["update people set name = 'robert' where id = 2"]).await;
        let err = f.execution.apply_edits(preview.id).await.unwrap_err();
        assert!(err.contains("row 2 was changed or deleted"), "{err}");
        assert_eq!(
            last_event(&f),
            QueryEvent::EditsFailed {
                id: preview.id,
                run_id: run,
                index: 0,
                row: Some(1),
                message: err,
            }
        );
        assert_eq!(names(&f).await, [Some("ann".into()), Some("robert".into())]);
        assert_eq!(
            f.execution.session_state(&id("db")).transaction,
            TransactionState::Idle
        );
    }

    #[tokio::test]
    async fn with_auto_commit_off_edits_join_the_transaction() {
        let f = fixture(10);
        let run = people(&f).await;
        f.execution.set_auto_commit(&id("db"), false);
        let first = [change(
            0,
            [Some("1"), Some("ann"), Some("30")],
            1,
            Some("anna"),
        )];
        let preview = preview_edits(&f, run, 0, &first).await.unwrap();
        let message = f.execution.apply_edits(preview.id).await.unwrap();
        assert!(message.contains("in the open transaction"), "{message}");
        assert!(matches!(
            last_event(&f),
            QueryEvent::EditsApplied {
                committed: false,
                ..
            }
        ));
        assert_eq!(
            f.execution.session_state(&id("db")).transaction,
            TransactionState::Active
        );
        // A conflict undoes only its own changes; the transaction stays.
        let second = [change(1, [Some("2"), Some("gone"), None], 1, Some("x"))];
        let preview = preview_edits(&f, run, 0, &second).await.unwrap();
        assert!(f.execution.apply_edits(preview.id).await.is_err());
        assert_eq!(
            f.execution.session_state(&id("db")).transaction,
            TransactionState::Active
        );
        assert_eq!(names(&f).await, [Some("anna".into()), Some("bob".into())]);
        f.execution
            .end_transaction(&id("db"), TransactionEnd::Rollback)
            .await
            .unwrap();
        assert_eq!(names(&f).await, [Some("ann".into()), Some("bob".into())]);
    }

    #[tokio::test]
    async fn aborting_or_replacing_a_preview_keeps_the_data() {
        let f = fixture(10);
        let run = people(&f).await;
        let edits = [change(0, [Some("1"), Some("ann"), Some("30")], 1, None)];
        let aborted = |id, run_id| QueryEvent::EditsAborted {
            id,
            run_id,
            index: 0,
        };
        let gone = || Err(NOTHING_PENDING.to_owned());
        let first = f.execution.prepare_edits(run, 0, &edits).await.unwrap();
        // Another grid's review replaces it: the first grid is released.
        let other = run_ok(&f, &["select id, name, age from people order by id"]).await;
        f.events.lock().unwrap().clear();
        let second = f.execution.prepare_edits(run, 0, &edits).await;
        assert!(second.is_err(), "the run was replaced in its buffer");
        assert!(f.events.lock().unwrap().is_empty());
        let second = f.execution.prepare_edits(other, 0, &edits).await.unwrap();
        assert!(second > first);
        assert_eq!(*f.events.lock().unwrap(), [aborted(first, run)]);
        // The stale id neither applies, aborts nor drops the newer review.
        assert_eq!(f.execution.apply_edits(first).await, gone());
        assert_eq!(f.execution.abort_edits(first), gone());
        f.execution.drop_edits(first);
        assert!(f.execution.edit_preview(first).is_err());
        assert_eq!(f.execution.edit_preview(second).unwrap().id, second);
        assert_eq!(f.events.lock().unwrap().len(), 1);
        // Closed or cancelled: over, once.
        f.execution.abort_edits(second).unwrap();
        assert_eq!(last_event(&f), aborted(second, other));
        assert_eq!(f.execution.abort_edits(second), gone());
        assert_eq!(f.execution.apply_edits(second).await, gone());
        // Neovim went away: whatever waits is dropped and the panel told.
        let third = f.execution.prepare_edits(other, 0, &edits).await.unwrap();
        f.events.lock().unwrap().clear();
        f.execution.editor_changed(&EditorStatus::Ready {
            version: String::new(),
            nvim_path: String::new(),
            cwd: String::new(),
            querymoon_flag: None,
        });
        assert!(f.events.lock().unwrap().is_empty());
        f.execution.editor_changed(&EditorStatus::Exited {
            message: String::new(),
            crashed: false,
        });
        f.execution.editor_changed(&EditorStatus::Starting);
        assert_eq!(*f.events.lock().unwrap(), [aborted(third, other)]);
        assert_eq!(f.execution.apply_edits(third).await, gone());
        // It could not be shown: the request's answer says so, not an event.
        let fourth = f.execution.prepare_edits(other, 0, &edits).await.unwrap();
        f.execution.drop_edits(fourth);
        assert_eq!(f.events.lock().unwrap().len(), 1);
        assert_eq!(f.execution.apply_edits(fourth).await, gone());
        let run = other;
        assert_eq!(names(&f).await, [Some("ann".into()), Some("bob".into())]);
        // Nothing to save, or edits that do not fit, give no preview.
        let same = [change(
            0,
            [Some("1"), Some("ann"), Some("30")],
            1,
            Some("ann"),
        )];
        assert_eq!(
            preview_edits(&f, run, 0, &same).await,
            Err("Nothing changed".into())
        );
        let key = [change(
            0,
            [Some("1"), Some("ann"), Some("30")],
            0,
            Some("9"),
        )];
        assert!(preview_edits(&f, run, 0, &key).await.is_err());
    }

    #[tokio::test]
    async fn applying_waits_for_no_running_query_and_a_failed_transaction() {
        let f = fixture(10);
        // A database error (STRICT refuses text in an integer column).
        run_ok(
            &f,
            &[
                "create table strict_t (id integer primary key, n integer) strict",
                "insert into strict_t values (1, 1)",
            ],
        )
        .await;
        let strict = run_ok(&f, &["select id, n from strict_t"]).await;
        let bad = [RowEdit {
            row: 0,
            original: vec![Some("1".into()), Some("1".into())],
            changes: vec![crate::editing::CellChange {
                column: 1,
                value: Some("abc".into()),
            }],
        }];
        let preview = preview_edits(&f, strict, 0, &bad).await.unwrap();
        let err = f.execution.apply_edits(preview.id).await.unwrap_err();
        assert!(err.starts_with("Nothing saved: row 1: "), "{err}");
        let run = people(&f).await;
        let edits = [change(
            0,
            [Some("1"), Some("ann"), Some("30")],
            2,
            Some("x"),
        )];
        // A busy connection refuses.
        let preview = preview_edits(&f, run, 0, &edits).await.unwrap();
        let canceller = f
            .execution
            .sessions
            .session(&id("db"))
            .await
            .unwrap()
            .canceller();
        lock(&f.execution.running).insert(
            id("db"),
            Running {
                separate: false,
                cancelled: Arc::default(),
                canceller: Some(canceller),
            },
        );
        let err = f.execution.apply_edits(preview.id).await.unwrap_err();
        assert!(err.contains("a query is running on db"), "{err}");
    }

    /// Polls `future` until `ready` says the work it started got where the test
    /// wants it, then drops it, as the language server does with requests on exit.
    async fn drop_when(future: impl Future, ready: impl Fn() -> bool) {
        let mut future = std::pin::pin!(future);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let poll =
                std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx))).await;
            assert!(poll.is_pending(), "finished before it could be dropped");
            if ready() {
                return;
            }
            assert!(Instant::now() < deadline, "never got there");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Waits until `done` holds.
    async fn eventually(done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "never happened");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// A connection of the test's own to the fixture's database, failing at
    /// once when it is locked.
    fn probe(f: &Fixture) -> rusqlite::Connection {
        let probe = rusqlite::Connection::open(f.dir.path().join("x.db")).unwrap();
        probe.busy_timeout(Duration::ZERO).unwrap();
        probe
    }

    /// A commit waits for its lock: it holds SQLite's pending lock meanwhile,
    /// which keeps new readers out.
    fn commit_waits(probe: &rusqlite::Connection) -> bool {
        match probe.query_row("select count(*) from n", [], |r| r.get::<_, i64>(0)) {
            Ok(_) => false,
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::DatabaseBusy =>
            {
                true
            }
            Err(err) => panic!("{err}"),
        }
    }

    fn column(probe: &rusqlite::Connection, sql: &str) -> Vec<Option<String>> {
        let mut statement = probe.prepare(sql).unwrap();
        statement
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// The connection takes runs, commits and rollbacks again.
    async fn usable(f: &Fixture) {
        let db = id("db");
        assert!(!lock(&f.execution.running).contains_key(&db));
        run_ok(f, &["select count(*) from n"]).await;
        f.execution.set_auto_commit(&db, false);
        run_ok(f, &["delete from n where v = 25"]).await;
        assert_eq!(transaction(f), TransactionState::Active);
        f.execution
            .end_transaction(&db, TransactionEnd::Rollback)
            .await
            .unwrap();
        run_ok(f, &["delete from n where v = 25"]).await;
        f.execution
            .end_transaction(&db, TransactionEnd::Commit)
            .await
            .unwrap();
        assert_eq!(transaction(f), TransactionState::Idle);
        f.execution.set_auto_commit(&db, true);
    }

    #[test]
    fn a_running_guard_removes_only_its_own_entry() {
        let f = fixture(10);
        let db = id("db");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let session = rt.block_on(f.execution.sessions.session(&db)).unwrap();
        let first = Arc::new(AtomicBool::new(false));
        let guard = f.execution.claim(&db, &first).unwrap();
        assert!(f.execution.claim(&db, &first).is_none(), "busy");
        assert!(lock(&f.execution.running)[&db].canceller.is_none());
        guard.arm(&session);
        assert!(lock(&f.execution.running)[&db].canceller.is_some());
        drop(guard);
        assert!(!lock(&f.execution.running).contains_key(&db));
        // A later entry for the same connection stays, and is not armed.
        let guard = f.execution.claim(&db, &first).unwrap();
        let later = Arc::new(AtomicBool::new(false));
        lock(&f.execution.running).insert(
            db.clone(),
            Running {
                separate: false,
                cancelled: Arc::clone(&later),
                canceller: None,
            },
        );
        guard.arm(&session);
        drop(guard);
        let running = lock(&f.execution.running);
        let entry = running.get(&db).unwrap();
        assert!(Arc::ptr_eq(&entry.cancelled, &later));
        assert!(entry.canceller.is_none());
    }

    #[tokio::test]
    async fn a_dropped_commit_or_rollback_still_ends_the_transaction() {
        let f = fixture(10);
        let db = id("db");
        let probe = probe(&f);
        f.execution.set_auto_commit(&db, false);
        run_ok(&f, &["delete from n where v > 20"]).await;
        // A reader keeps the commit waiting for its lock.
        let reader = rusqlite::Connection::open(f.dir.path().join("x.db")).unwrap();
        reader.execute_batch("begin").unwrap();
        reader
            .query_row("select count(*) from n", [], |r| r.get::<_, i64>(0))
            .unwrap();
        assert!(!commit_waits(&probe));
        let commit = f.execution.end_transaction(&db, TransactionEnd::Commit);
        drop_when(commit, || commit_waits(&probe)).await;
        reader.execute_batch("commit").unwrap();
        // The commit went through, and the header was told.
        eventually(|| transaction(&f) == TransactionState::Idle).await;
        assert!(!lock(&f.execution.running).contains_key(&db));
        assert_eq!(
            column(&probe, "select cast(count(*) as text) from n"),
            [Some("20".into())]
        );
        usable(&f).await;
        // A rollback dropped at once still rolls back.
        f.execution.set_auto_commit(&db, false);
        run_ok(&f, &["delete from n where v = 1"]).await;
        assert_eq!(transaction(&f), TransactionState::Active);
        let rollback = f.execution.end_transaction(&db, TransactionEnd::Rollback);
        drop_when(rollback, || true).await;
        eventually(|| transaction(&f) == TransactionState::Idle).await;
        assert!(!lock(&f.execution.running).contains_key(&db));
        assert_eq!(
            column(&probe, "select cast(min(v) as text) from n"),
            [Some("1".into())]
        );
        f.execution.set_auto_commit(&db, true);
        usable(&f).await;
    }

    #[tokio::test]
    async fn a_dropped_apply_still_finishes_and_tells_the_panel() {
        let f = fixture(10);
        let db = id("db");
        let probe = probe(&f);
        let run = people(&f).await;
        let edits = [change(
            0,
            [Some("1"), Some("ann"), Some("30")],
            1,
            Some("anna"),
        )];
        let preview = preview_edits(&f, run, 0, &edits).await.unwrap();
        // A reader keeps the apply's commit waiting for its lock, after its
        // transaction began and the row was updated.
        let reader = rusqlite::Connection::open(f.dir.path().join("x.db")).unwrap();
        reader.execute_batch("begin").unwrap();
        reader
            .query_row("select count(*) from people", [], |r| r.get::<_, i64>(0))
            .unwrap();
        f.events.lock().unwrap().clear();
        let apply = f.execution.apply_edits(preview.id);
        drop_when(apply, || commit_waits(&probe)).await;
        reader.execute_batch("commit").unwrap();
        let applying = QueryEvent::EditsApplying {
            id: preview.id,
            run_id: run,
            index: 0,
        };
        let applied = QueryEvent::EditsApplied {
            id: preview.id,
            run_id: run,
            index: 0,
            committed: true,
            message: "db: saved 1 row of people".into(),
        };
        eventually(|| f.events.lock().unwrap().contains(&applied)).await;
        assert_eq!(*f.events.lock().unwrap(), [applying, applied]);
        assert!(!lock(&f.execution.running).contains_key(&db));
        assert_eq!(transaction(&f), TransactionState::Idle);
        assert_eq!(
            column(&probe, "select name from people order by id"),
            [Some("anna".into()), Some("bob".into())]
        );
        usable(&f).await;
        // Applying works again too.
        let run = run_ok(&f, &["select id, name, age from people order by id"]).await;
        let edits = [change(1, [Some("2"), Some("bob"), None], 1, Some("bobby"))];
        let preview = preview_edits(&f, run, 0, &edits).await.unwrap();
        f.execution.apply_edits(preview.id).await.unwrap();
        assert_eq!(
            column(&probe, "select name from people order by id"),
            [Some("anna".into()), Some("bobby".into())]
        );
    }
}
