//! MySQL and MariaDB sessions via `mysql_async`. A server's databases are the
//! schema level (decision record 0030).

use super::my_exec::MyExec;
use super::result::{CellValues, ExecError, Outcome, Page, Problem, Severity};
use super::watch::TransactionWatch;
use super::{
    Asking, Column, ConnectError, Constraint, ConstraintKind, Credentials, DbError,
    ForeignKeyTarget, Index, Relation, RelationKind, Routine, RoutineKind, Sequence,
    TransactionState, Trigger, referential_action,
};
use crate::config::{MysqlConfig, SslMode};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Opts, OptsBuilder, SslOpts, Value};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A metadata connection unused for longer than this is pinged before use.
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// Databases of the server itself, not shown (like `pg_catalog`).
const SYSTEM_DATABASES: &str = "'mysql', 'information_schema', 'performance_schema', 'sys'";

/// `ER_ACCESS_DENIED_ERROR`: wrong user or password, or a required one missing.
const ACCESS_DENIED: u16 = 1045;
/// `ER_ACCESS_DENIED_NO_PASSWORD_ERROR`: MariaDB for plugins that check no
/// password of the database itself.
const ACCESS_DENIED_NO_PASSWORD: u16 = 1698;
/// `ER_PARSE_ERROR`: a syntax error.
const PARSE_ERROR: u16 = 1064;
/// `ER_UNSUPPORTED_PS`: the statement cannot be prepared (so not checked).
const UNSUPPORTED_PS: u16 = 1295;

/// How long the server waits for the app to read an open result before it
/// gives up on the connection (the default is a minute; a result is often
/// looked at for longer before scrolling on).
const NET_WRITE_TIMEOUT: &str = "set session net_write_timeout = 86400";

/// Phrases a `mysql_async` error for users: the server's message when there is
/// one, otherwise the error and its causes (e.g. "connection refused").
pub(super) fn describe(err: &mysql_async::Error) -> DbError {
    if let mysql_async::Error::Server(server) = err {
        return DbError(server.message.clone());
    }
    let mut message = match err {
        mysql_async::Error::Io(io) => io.to_string(),
        mysql_async::Error::Driver(driver) => driver.to_string(),
        other => other.to_string(),
    };
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !message.contains(&text) {
            message.push_str(": ");
            message.push_str(&text);
        }
        source = cause.source();
    }
    DbError(message)
}

/// Whether an error means the connection is gone.
pub(super) fn is_lost(err: &mysql_async::Error) -> bool {
    err.is_fatal()
}

/// Where a syntax error points: MySQL says `... near '<text>' at line <n>`,
/// with the text following the error (cut after 80 characters; empty at the
/// end). The byte offset of that text in `sql`, searched from line `n`.
pub(super) fn syntax_position(message: &str, sql: &str) -> Option<usize> {
    let start = message.find("near '")? + "near '".len();
    let end = message.rfind("' at line ")?;
    let near = message.get(start..end)?;
    let line: usize = message[end + "' at line ".len()..].trim().parse().ok()?;
    let line_start = if line <= 1 {
        0
    } else {
        sql.match_indices('\n').nth(line - 2).map(|(i, _)| i + 1)?
    };
    if near.is_empty() {
        return Some(sql.trim_end().len());
    }
    sql[line_start..]
        .find(near)
        .map(|i| line_start + i)
        .or_else(|| sql.find(near))
}

/// Phrases an execution error, with the position a syntax error points at.
pub(super) fn exec_error(err: &mysql_async::Error, sql: &str) -> ExecError {
    let position = match err {
        mysql_async::Error::Server(server) if server.code == PARSE_ERROR => {
            syntax_position(&server.message, sql)
        }
        _ => None,
    };
    ExecError {
        message: describe(err).0,
        position,
    }
}

/// Turns a failed prepare into a problem with the statement, or an error when
/// the failure is not about the statement (connection lost).
fn classify(err: &mysql_async::Error, sql: &str) -> Result<Option<Problem>, DbError> {
    let mysql_async::Error::Server(server) = err else {
        return Err(describe(err));
    };
    if server.code == UNSUPPORTED_PS {
        return Ok(None);
    }
    let located = exec_error(err, sql);
    Ok(Some(Problem {
        message: located.message,
        position: located.position,
        severity: if server.code == PARSE_ERROR {
            Severity::Error
        } else {
            Severity::Warning
        },
    }))
}

/// A string literal that cannot break out of its quotes, whatever the SQL mode.
pub(super) fn literal(text: &str) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(text.len() * 2 + 24);
    hex.push_str("convert(X'");
    for b in text.bytes() {
        let _ = write!(hex, "{b:02x}");
    }
    hex.push_str("' using utf8mb4)");
    hex
}

/// A quoted identifier.
pub(super) fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// The statement that makes `database` the default one.
#[must_use]
pub fn use_sql(database: &str) -> String {
    format!("use {}", quote_ident(database))
}

/// Connection options; `tls` with TLS (certificates are not verified, like
/// libpq's `prefer`/`require`). A `token` may be sent as cleartext over TLS:
/// servers that check it elsewhere (cloud logins, PAM) ask for that.
fn opts(
    config: &MysqlConfig,
    password: Option<&str>,
    token: bool,
    database: Option<&str>,
    tls: bool,
) -> Opts {
    let mut builder = OptsBuilder::default()
        .ip_or_hostname(config.host.clone())
        .tcp_port(config.port)
        .user(Some(config.user.clone()))
        .pass(password.map(str::to_owned))
        .db_name(database.map(str::to_owned))
        // Connecting to localhost would switch to the Unix socket otherwise.
        .prefer_socket(false)
        .stmt_cache_size(0)
        .enable_cleartext_plugin(token && tls);
    if tls {
        builder = builder.ssl_opts(Some(
            SslOpts::default()
                .with_danger_accept_invalid_certs(true)
                .with_danger_skip_domain_validation(true),
        ));
    }
    builder.into()
}

async fn connect_with(opts: Opts) -> Result<Conn, mysql_async::Error> {
    match tokio::time::timeout(CONNECT_TIMEOUT, Conn::new(opts)).await {
        Ok(result) => result,
        Err(_) => Err(mysql_async::Error::Other(
            "timed out connecting to the server".into(),
        )),
    }
}

/// Phrases a failed connect, keeping whether it was about the password.
fn describe_connect(err: &mysql_async::Error) -> ConnectError {
    ConnectError {
        message: describe(err).0,
        auth_failed: matches!(err, mysql_async::Error::Server(s) if s.code == ACCESS_DENIED),
        login_rejected: matches!(
            err,
            mysql_async::Error::Server(s)
                if matches!(s.code, ACCESS_DENIED | ACCESS_DENIED_NO_PASSWORD)
        ),
    }
}

/// Logs in with `credentials` (see [`connect_once`]).
async fn connect(
    config: &MysqlConfig,
    credentials: &Credentials,
    asking: Asking,
    database: Option<&str>,
) -> Result<(Conn, Opts), ConnectError> {
    let mut attempt = credentials.first(asking).await?;
    loop {
        let token = credentials.is_token();
        match connect_once(config, attempt.password(), token, database).await {
            Ok(connected) => return Ok(connected),
            Err(err) => attempt = credentials.after(attempt, err, asking).await?,
        }
    }
}

/// Connects as `ssl_mode` says: `prefer` falls back to a plain connection when
/// the server offers no TLS. Returns the options that worked.
async fn connect_once(
    config: &MysqlConfig,
    password: Option<&str>,
    token: bool,
    database: Option<&str>,
) -> Result<(Conn, Opts), ConnectError> {
    let tls = config.ssl_mode != SslMode::Disable;
    let first = opts(config, password, token, database, tls);
    match connect_with(first.clone()).await {
        Ok(conn) => Ok((conn, first)),
        Err(mysql_async::Error::Driver(mysql_async::DriverError::NoClientSslFlagFromServer))
            if config.ssl_mode == SslMode::Prefer =>
        {
            let plain = opts(config, password, token, database, false);
            match connect_with(plain.clone()).await {
                Ok(conn) => Ok((conn, plain)),
                Err(err) => Err(describe_connect(&err)),
            }
        }
        Err(mysql_async::Error::Driver(mysql_async::DriverError::NoClientSslFlagFromServer)) => {
            Err(ConnectError::from(DbError(
                "the server does not support TLS (ssl_mode = \"require\")".into(),
            )))
        }
        Err(err) => Err(describe_connect(&err)),
    }
}

/// Kills the query running on the execution connection, from a connection of
/// its own (`KILL QUERY`). Holds the options and the connection id; the login
/// may need a newer token than the execution connection had.
#[derive(Clone)]
pub struct Killer {
    target: Arc<Mutex<Option<(Opts, u32)>>>,
    credentials: Credentials,
}

impl Killer {
    fn new(credentials: Credentials) -> Self {
        Self {
            target: Arc::default(),
            credentials,
        }
    }

    fn set(&self, target: Option<(Opts, u32)>) {
        *self.target.lock().unwrap_or_else(PoisonError::into_inner) = target;
    }

    /// Asks the server to stop whatever runs on the execution connection. Does
    /// nothing before it opened; failures are logged (the caller then waits).
    /// `false` when it failed because the server rejected the token.
    pub async fn kill(&self, asking: Asking) -> bool {
        let target = self
            .target
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some((opts, id)) = target else {
            return true;
        };
        let result = async {
            let mut conn = self.log_in(&opts, asking).await?;
            conn.query_drop(format!("kill query {id}"))
                .await
                .map_err(|e| describe(&e))?;
            conn.disconnect().await.map_err(|e| describe(&e))?;
            Ok::<_, ConnectError>(())
        }
        .await;
        match result {
            Ok(()) => true,
            Err(err) => {
                // A token provider error can include private command stderr.
                if self.credentials.is_token() {
                    tracing::warn!("cancelling the query failed with token credentials");
                } else {
                    tracing::warn!(sensitive = %err, "cancelling the query failed");
                }
                !(self.credentials.is_token() && err.login_rejected)
            }
        }
    }

    async fn log_in(&self, opts: &Opts, asking: Asking) -> Result<Conn, ConnectError> {
        let mut attempt = self.credentials.first(asking).await?;
        loop {
            let password = attempt.password().map(str::to_owned);
            let opts = OptsBuilder::from_opts(opts.clone()).pass(password);
            match connect_with(opts.into()).await {
                Ok(conn) => return Ok(conn),
                Err(err) => {
                    let err = describe_connect(&err);
                    attempt = self.credentials.after(attempt, err, asking).await?;
                }
            }
        }
    }

    /// Obtains a new token after a kill was rejected.
    pub async fn renew_token(&self) -> Result<(), DbError> {
        self.credentials.renew().await
    }
}

/// The metadata connection and when it was last used.
struct Meta {
    conn: Conn,
    used: Instant,
}

pub struct MySession {
    meta: tokio::sync::Mutex<Meta>,
    config: MysqlConfig,
    credentials: Credentials,
    /// MariaDB rather than MySQL (some catalog queries differ).
    mariadb: bool,
    /// The server's version for users, read once when connecting (it is asked
    /// for when offering Analyze, which must not wait for the metadata connection).
    version: String,
    /// The execution connection, opened on first use and separate from the one
    /// used for metadata, so browsing works while a result is open or a query runs.
    exec: tokio::sync::Mutex<Option<MyExec>>,
    killer: Killer,
    /// The default database (`USE`).
    default_database: Mutex<Option<String>>,
    /// The execution connection can override the default with USE.
    execution_database: Mutex<Option<String>>,
    /// The default changed: `USE` it on the execution connection before the
    /// next statement (until then a `USE` of the user's stays). Cleared only
    /// once the `USE` succeeded (`USE` is not transactional, so that is for good).
    exec_db_stale: std::sync::atomic::AtomicBool,
    /// Counts execution connections opened: a transaction lives on one.
    exec_generation: std::sync::atomic::AtomicU64,
    /// Whether a transaction lives on the execution connection (lost with it).
    watch: TransactionWatch,
}

impl MySession {
    pub async fn connect(
        config: &MysqlConfig,
        credentials: &Credentials,
        asking: Asking,
    ) -> Result<Self, ConnectError> {
        let database = config.database.as_deref();
        let (mut conn, _) = connect(config, credentials, asking, database).await?;
        let version: Option<String> = conn
            .query_first("select version()")
            .await
            .map_err(|e| ConnectError::from(describe(&e)))?;
        Ok(Self {
            meta: tokio::sync::Mutex::new(Meta {
                conn,
                used: Instant::now(),
            }),
            config: config.clone(),
            credentials: credentials.clone(),
            mariadb: version.as_deref().is_some_and(|v| v.contains("MariaDB")),
            version: version_label(version.as_deref().unwrap_or_default()),
            exec: tokio::sync::Mutex::new(None),
            killer: Killer::new(credentials.clone()),
            default_database: Mutex::new(config.database.clone()),
            execution_database: Mutex::new(None),
            exec_db_stale: std::sync::atomic::AtomicBool::new(false),
            exec_generation: std::sync::atomic::AtomicU64::new(0),
            watch: TransactionWatch::default(),
        })
    }

    /// Last known database on the execution connection, including user USE statements.
    pub fn execution_database(&self) -> Option<String> {
        self.execution_database
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn remember_database(&self, database: Option<String>) {
        *self
            .execution_database
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = database;
    }

    fn database(&self) -> Option<String> {
        self.default_database
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The metadata connection; reconnected first when the server closed it
    /// (e.g. after `wait_timeout`).
    async fn meta(&self, asking: Asking) -> Result<tokio::sync::MutexGuard<'_, Meta>, DbError> {
        let mut meta = self.meta.lock().await;
        let lost = meta.conn.is_disconnected()
            || (meta.used.elapsed() > IDLE_CHECK && meta.conn.ping().await.is_err());
        if lost {
            let database = self.database();
            let (conn, _) = connect(&self.config, &self.credentials, asking, database.as_deref())
                .await
                .map_err(DbError::from)?;
            meta.conn = conn;
        }
        meta.used = Instant::now();
        Ok(meta)
    }

    /// Rows of a metadata query, every value as text.
    pub(super) async fn rows(&self, sql: &str) -> Result<Vec<Vec<Option<String>>>, DbError> {
        self.rows_as(sql, Asking::User).await
    }

    async fn rows_as(
        &self,
        sql: &str,
        asking: Asking,
    ) -> Result<Vec<Vec<Option<String>>>, DbError> {
        let rows: Vec<mysql_async::Row> = self
            .meta(asking)
            .await?
            .conn
            .query(sql)
            .await
            .map_err(|e| describe(&e))?;
        Ok(rows
            .into_iter()
            .map(|row| row.unwrap().into_iter().map(text).collect())
            .collect())
    }

    /// Changes the default database: at once on the metadata connection, on
    /// the execution connection before its next statement. MySQL cannot leave
    /// a database, so clearing it reconnects the metadata connection and leaves
    /// the execution connection where it is until it reconnects.
    pub async fn set_default_schema(&self, database: Option<String>) -> Result<(), DbError> {
        {
            let mut meta = self.meta(Asking::User).await?;
            if let Some(database) = &database {
                meta.conn
                    .query_drop(use_sql(database))
                    .await
                    .map_err(|e| describe(&e))?;
            } else {
                let (conn, _) = connect(&self.config, &self.credentials, Asking::User, None)
                    .await
                    .map_err(DbError::from)?;
                meta.conn = conn;
            }
        }
        self.exec_db_stale
            .store(database.is_some(), std::sync::atomic::Ordering::SeqCst);
        *self
            .default_database
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = database;
        Ok(())
    }

    /// Handle that kills the query running on the execution connection.
    pub fn killer(&self) -> Killer {
        self.killer.clone()
    }

    /// Forgets a lost execution connection; a transaction open on it is lost.
    fn drop_lost(&self, exec: &mut Option<MyExec>) {
        if let Some(old) = exec.take() {
            old.close();
        }
        self.watch.connection_lost();
    }

    /// After a command on the execution connection failed: if the connection
    /// is gone, forgets it, and a lost transaction becomes the error.
    /// When the command was a commit (`commit`), the transaction is not lost
    /// but its outcome unknown ([`super::COMMIT_OUTCOME_UNKNOWN`]): the server
    /// may have committed before the connection went.
    async fn check_lost<E: From<DbError>>(
        &self,
        exec: &mut Option<MyExec>,
        commit: bool,
    ) -> Result<(), E> {
        if let Some(open) = exec.as_ref()
            && open.is_lost().await
        {
            let unknown = commit.then(|| self.watch.commit_interrupted()).flatten();
            self.drop_lost(exec);
            if let Some(err) = unknown {
                return Err(err.into());
            }
            self.watch.refuse()?;
        }
        Ok(())
    }

    /// Opens the execution connection if it is not open (or was lost). Refuses
    /// while a transaction lost with the old one is not rolled back, so nothing
    /// runs as if that transaction were still open.
    async fn ensure_exec(&self, exec: &mut Option<MyExec>) -> Result<(), DbError> {
        if let Some(open) = exec.as_ref() {
            open.check().await;
        }
        if exec.as_ref().is_none_or(MyExec::is_closed) {
            self.drop_lost(exec);
            self.watch.refuse()?;
            // A fresh connection is in the current default. Cleared before the
            // default is read, so a change meanwhile marks it stale again.
            self.exec_db_stale
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let database = self.database();
            let (mut conn, opts) = connect(
                &self.config,
                &self.credentials,
                Asking::User,
                database.as_deref(),
            )
            .await
            .map_err(DbError::from)?;
            conn.query_drop(NET_WRITE_TIMEOUT)
                .await
                .map_err(|e| describe(&e))?;
            let killer_opts = OptsBuilder::from_opts(opts).db_name(None::<String>);
            self.killer.set(Some((killer_opts.into(), conn.id())));
            *exec = Some(MyExec::start(conn, self.killer.clone()));
            self.remember_database(database);
            self.exec_generation
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }

    pub async fn prepare_execution(&self) -> Result<(), DbError> {
        self.ensure_exec(&mut *self.exec.lock().await).await
    }

    pub async fn execute(
        &self,
        sql: &str,
        page_size: usize,
        values: CellValues,
        messages: Option<super::MessageSink>,
    ) -> Result<Outcome, ExecError> {
        let mut guard = self.exec.lock().await;
        self.ensure_exec(&mut guard).await?;
        let Some(exec) = guard.as_ref() else {
            return Err(ExecError::new("no execution connection"));
        };
        let result = async {
            self.sync_database(exec).await?;
            exec.execute(sql, page_size, values, messages).await
        }
        .await;
        match result {
            // Every statement reports the state it left (OK packet), which
            // keeps the watch current within a run: a `BEGIN`, `COMMIT`, an
            // implicit commit (DDL) count before the run ends (#103).
            Ok((outcome, state)) => {
                self.watch.observed(state);
                if matches!(outcome, Outcome::Done { .. }) {
                    crate::split::update_mysql_database(
                        sql,
                        &mut self
                            .execution_database
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner),
                    );
                }
                Ok(outcome)
            }
            // Failed because the connection was lost: with a transaction, that
            // is what the user needs to know (a typed commit: that its outcome
            // is unknown).
            Err(err) => {
                let commit = super::command_of(sql) == "COMMIT";
                self.check_lost::<ExecError>(&mut guard, commit).await?;
                Err(err)
            }
        }
    }

    /// `USE`s the default database on the execution connection when it
    /// changed; a failed `USE` leaves it marked, so it is tried again before
    /// the next statement.
    async fn sync_database(&self, exec: &MyExec) -> Result<(), DbError> {
        use std::sync::atomic::Ordering::SeqCst;
        // Taken (not just read), so a change while this runs marks it again.
        if !self.exec_db_stale.swap(false, SeqCst) {
            return Ok(());
        }
        let Some(database) = self.database() else {
            return Ok(());
        };
        exec.batch(&use_sql(&database)).await.inspect_err(|_| {
            self.exec_db_stale.store(true, SeqCst);
        })?;
        self.remember_database(Some(database));
        Ok(())
    }

    /// Which execution connection is open (changes when it is replaced).
    pub fn exec_generation(&self) -> u64 {
        self.exec_generation
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Runs an `UPDATE` on execution connection `generation` only (never on a
    /// new one: a transaction begun on the old one is gone); returns the rows
    /// it matched.
    pub async fn update(&self, sql: &str, generation: u64) -> Result<u64, ExecError> {
        let mut exec = self.exec.lock().await;
        let lost = || ExecError::new("the connection to the server was lost");
        if self.exec_generation() != generation {
            return Err(lost());
        }
        let Some(open) = exec.as_ref().filter(|e| !e.is_closed()) else {
            self.drop_lost(&mut exec);
            return Err(lost());
        };
        let result = async {
            self.sync_database(open).await?;
            open.update(sql).await
        }
        .await;
        if result.is_err() {
            self.check_lost::<ExecError>(&mut exec, false).await?;
        }
        result
    }

    /// The transaction state of the execution connection: idle when it is not
    /// open, lost when it was lost with a transaction (until rolled back).
    pub async fn transaction_state(&self) -> Result<TransactionState, DbError> {
        let mut guard = self.exec.lock().await;
        if let Some(exec) = guard.as_ref().filter(|e| !e.is_closed()) {
            match exec.transaction_state().await {
                Ok(state) => {
                    self.watch.observed(state);
                    return Ok(state);
                }
                Err(err) if !exec.is_lost().await => return Err(err),
                Err(_) => {} // Lost (also while asking).
            }
        }
        self.drop_lost(&mut guard);
        Ok(self.watch.lost().unwrap_or(TransactionState::Idle))
    }

    /// Runs a transaction statement (`begin`, `commit`, `rollback`) on the
    /// execution connection, closing its open result first.
    /// While a transaction is lost only `rollback` works (it just forgets it).
    pub async fn transaction(&self, sql: &str) -> Result<(), DbError> {
        let mut exec = self.exec.lock().await;
        if let Some(lost) = self.watch.end_lost(sql) {
            return lost;
        }
        self.ensure_exec(&mut exec).await?;
        let Some(open) = exec.as_ref() else {
            return Err(DbError("no execution connection".into()));
        };
        match open.batch(sql).await {
            Ok(()) => {
                self.watch.ended_or_begun(sql);
                Ok(())
            }
            Err(err) => {
                // A lost connection leaves the transaction lost (state); lost
                // during a commit, its outcome is unknown (the error).
                match self.check_lost::<DbError>(&mut exec, sql == "commit").await {
                    Err(unknown) if sql == "commit" => Err(unknown),
                    _ => Err(err),
                }
            }
        }
    }

    pub async fn close_result(&self) {
        if let Some(exec) = self.exec.lock().await.as_ref() {
            exec.close_result().await;
        }
    }

    pub async fn fetch(&self, page_size: usize) -> Result<Page, DbError> {
        let mut guard = self.exec.lock().await;
        let Some(exec) = guard.as_ref() else {
            return Err(DbError("nothing has been executed yet".into()));
        };
        let page = exec.fetch(page_size).await;
        if page.is_err() {
            self.check_lost::<DbError>(&mut guard, false).await?;
        }
        page
    }

    /// Checks a statement by preparing it on the metadata connection (nothing
    /// runs). Statements MySQL cannot prepare are not checked. Background work.
    pub async fn check(&self, sql: &str) -> Result<Option<Problem>, DbError> {
        let mut meta = self.meta(Asking::Never).await?;
        match meta.conn.prep(sql).await {
            Ok(statement) => {
                meta.conn.close(statement).await.map_err(|e| describe(&e))?;
                Ok(None)
            }
            Err(err) => classify(&err, sql),
        }
    }

    pub fn server_version(&self) -> String {
        self.version.clone()
    }

    pub async fn schemas_as(&self, asking: Asking) -> Result<Vec<String>, DbError> {
        let sql = format!(
            "select schema_name from information_schema.schemata \
             where schema_name not in ({SYSTEM_DATABASES}) order by schema_name"
        );
        Ok(self
            .rows_as(&sql, asking)
            .await?
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect())
    }

    pub async fn relations(&self, schema: &str) -> Result<Vec<Relation>, DbError> {
        Ok(self
            .rows(&format!(
                "select table_name, table_type from information_schema.tables \
                 where table_schema = {} and table_type <> 'SEQUENCE' order by table_name",
                literal(schema)
            ))
            .await?
            .into_iter()
            .map(|r| {
                let mut r = r.into_iter();
                let name = r.next().flatten().unwrap_or_default();
                let view = r.next().flatten().as_deref() == Some("VIEW");
                Relation {
                    name,
                    kind: if view {
                        RelationKind::View
                    } else {
                        RelationKind::Table
                    },
                    indexable: !view,
                    materialized: false,
                }
            })
            .collect())
    }

    pub async fn routines(&self, schema: &str) -> Result<Vec<Routine>, DbError> {
        // A procedure's parameters show their mode (`IN`, `OUT`, `INOUT`); a
        // function's are all `IN` (MySQL says so, MariaDB does not), and its
        // result is the parameter at position 0. One row per parameter, joined
        // here rather than with `group_concat` (which cuts at 1024 bytes).
        let rows = self
            .rows(&format!(
                "select r.routine_name, r.routine_type, r.dtd_identifier, \
                 concat_ws(' ', if(r.routine_type = 'PROCEDURE', p.parameter_mode, null), \
                           p.parameter_name, p.dtd_identifier) \
                 from information_schema.routines r \
                 left join information_schema.parameters p \
                   on p.specific_schema = r.routine_schema \
                  and p.specific_name = r.specific_name and p.ordinal_position > 0 \
                 where r.routine_schema = {} \
                   and r.routine_type in ('FUNCTION', 'PROCEDURE') \
                 order by r.routine_name, r.routine_type, p.ordinal_position",
                literal(schema)
            ))
            .await?;
        Ok(routines_from_rows(rows))
    }

    /// MariaDB's sequences (MySQL has none).
    pub async fn sequences(&self, schema: &str) -> Result<Vec<Sequence>, DbError> {
        if !self.mariadb {
            return Ok(Vec::new());
        }
        Ok(self
            .rows(&format!(
                "select table_name from information_schema.tables \
                 where table_schema = {} and table_type = 'SEQUENCE' order by table_name",
                literal(schema)
            ))
            .await?
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .map(|name| Sequence {
                name,
                data_type: None,
            })
            .collect())
    }

    pub async fn triggers(&self, schema: &str, relation: &str) -> Result<Vec<Trigger>, DbError> {
        let rows = self
            .rows(&format!(
                "select trigger_name, action_timing, event_manipulation \
                 from information_schema.triggers \
                 where event_object_schema = {} and event_object_table = {} \
                 order by trigger_name",
                literal(schema),
                literal(relation)
            ))
            .await?;
        Ok(triggers_from_rows(rows))
    }

    pub async fn columns(&self, schema: &str, relation: &str) -> Result<Vec<Column>, DbError> {
        Ok(self
            .rows(&format!(
                "select c.column_name, c.column_type, c.is_nullable = 'YES', c.column_key = 'PRI', \
                 exists (select 1 from information_schema.key_column_usage k \
                         where k.table_schema = c.table_schema and k.table_name = c.table_name \
                           and k.column_name = c.column_name \
                           and k.referenced_table_name is not null) \
                 from information_schema.columns c \
                 where c.table_schema = {} and c.table_name = {} order by c.ordinal_position",
                literal(schema),
                literal(relation)
            ))
            .await?
            .into_iter()
            .map(|r| {
                let mut r = r.into_iter().map(Option::unwrap_or_default);
                let mut next = || r.next().unwrap_or_default();
                Column {
                    name: next(),
                    data_type: next(),
                    nullable: next() == "1",
                    primary_key: next() == "1",
                    foreign_key: next() == "1",
                }
            })
            .collect())
    }

    pub async fn constraints(
        &self,
        schema: &str,
        relation: &str,
    ) -> Result<Vec<Constraint>, DbError> {
        // MySQL's check names are unique per database, MariaDB's per table. A
        // unique key and a foreign key may share a name: key columns are
        // matched by whether they reference a table.
        let check_table = if self.mariadb {
            "and cc.table_name = tc.table_name"
        } else {
            ""
        };
        let rows = self
            .rows(&format!(
                "select tc.constraint_name, tc.constraint_type, k.column_name, \
                 nullif(k.referenced_table_schema, tc.table_schema), k.referenced_table_name, \
                 k.referenced_column_name, rc.delete_rule, rc.update_rule, cc.check_clause \
                 from information_schema.table_constraints tc \
                 left join information_schema.key_column_usage k \
                   on k.constraint_schema = tc.constraint_schema \
                  and k.table_name = tc.table_name and k.constraint_name = tc.constraint_name \
                  and tc.constraint_type <> 'CHECK' \
                  and (k.referenced_table_name is not null) = (tc.constraint_type = 'FOREIGN KEY') \
                 left join information_schema.referential_constraints rc \
                   on tc.constraint_type = 'FOREIGN KEY' \
                  and rc.constraint_schema = tc.constraint_schema \
                  and rc.table_name = tc.table_name and rc.constraint_name = tc.constraint_name \
                 left join information_schema.check_constraints cc \
                   on tc.constraint_type = 'CHECK' \
                  and cc.constraint_schema = tc.constraint_schema \
                  and cc.constraint_name = tc.constraint_name {check_table} \
                 where tc.table_schema = {} and tc.table_name = {} \
                 order by tc.constraint_name, tc.constraint_type, k.ordinal_position",
                literal(schema),
                literal(relation)
            ))
            .await?;
        let mut constraints = constraints_from_rows(rows);
        if self.mariadb {
            // MariaDB prints the condition without the parentheses MySQL adds.
            for c in &mut constraints {
                if let Some(definition) = c.definition.as_mut() {
                    *definition = format!("({definition})");
                }
            }
        }
        Ok(constraints)
    }

    pub async fn indexes(&self, schema: &str, relation: &str) -> Result<Vec<Index>, DbError> {
        // MariaDB has no functional key parts (MySQL's `expression`).
        let part = if self.mariadb {
            "s.column_name"
        } else {
            "coalesce(s.column_name, concat('(', s.expression, ')'))"
        };
        let rows = self
            .rows(&format!(
                "select s.index_name, {part}, s.sub_part, s.non_unique = 0, s.index_type, \
                 exists (select 1 from information_schema.table_constraints c \
                         where c.table_schema = s.table_schema and c.table_name = s.table_name \
                           and c.constraint_name = s.index_name \
                           and c.constraint_type in ('PRIMARY KEY', 'UNIQUE')) \
                 from information_schema.statistics s \
                 where s.table_schema = {} and s.table_name = {} \
                 order by s.index_name = 'PRIMARY' desc, s.index_name, s.seq_in_index",
                literal(schema),
                literal(relation)
            ))
            .await?;
        let mut indexes: Vec<Index> = Vec::new();
        for row in rows {
            let mut r = row.into_iter();
            let name = r.next().flatten().unwrap_or_default();
            let column = r.next().flatten().unwrap_or_else(|| "<expression>".into());
            let column = match r.next().flatten() {
                Some(length) => format!("{column}({length})"),
                None => column,
            };
            if let Some(index) = indexes.last_mut().filter(|i| i.name == name) {
                index.columns.push(column);
                continue;
            }
            let unique = r.next().flatten().as_deref() == Some("1");
            let method = r.next().flatten().map(|m| m.to_ascii_lowercase());
            let constraint = r.next().flatten().as_deref() == Some("1");
            indexes.push(Index {
                primary_key: name == "PRIMARY",
                name,
                columns: vec![column],
                unique,
                constraint,
                method,
                partial: false,
                predicate: None,
            });
        }
        Ok(indexes)
    }

    /// Background work.
    pub async fn catalog(&self) -> Result<super::catalog::Catalog, DbError> {
        use super::catalog::{Catalog, ColumnInfo, RelationInfo, SchemaCatalog};
        let mut schemas: Vec<SchemaCatalog> = self
            .schemas_as(Asking::Never)
            .await?
            .into_iter()
            .map(|name| SchemaCatalog {
                name,
                relations: Vec::new(),
            })
            .collect();
        let sql = format!(
            "select t.table_schema, t.table_name, t.table_type, t.table_comment, \
                 c.column_name, c.column_type, c.is_nullable = 'YES', c.column_key = 'PRI', \
                 c.column_default, c.column_comment \
                 from information_schema.tables t \
                 left join information_schema.columns c \
                   on c.table_schema = t.table_schema and c.table_name = t.table_name \
                 where t.table_schema not in ({SYSTEM_DATABASES}) \
                   and t.table_type <> 'SEQUENCE' \
                 order by t.table_schema, t.table_name, c.ordinal_position"
        );
        let rows = self.rows_as(&sql, Asking::Never).await?;
        for row in rows {
            let mut r = row.into_iter();
            let mut next = || r.next().flatten();
            let schema_name = next().unwrap_or_default();
            let relation_name = next().unwrap_or_default();
            let view = next().as_deref() == Some("VIEW");
            let comment = next().filter(|c| !(c.is_empty() || view && c == "VIEW"));
            let Some(schema) = schemas.iter_mut().find(|s| s.name == schema_name) else {
                continue;
            };
            if schema
                .relations
                .last()
                .is_none_or(|r| r.name != relation_name)
            {
                schema.relations.push(RelationInfo {
                    name: relation_name,
                    kind: if view {
                        RelationKind::View
                    } else {
                        RelationKind::Table
                    },
                    comment,
                    columns: Vec::new(),
                });
            }
            if let (Some(name), Some(relation)) = (next(), schema.relations.last_mut()) {
                relation.columns.push(ColumnInfo {
                    name,
                    data_type: next().unwrap_or_default(),
                    nullable: next().as_deref() != Some("0"),
                    primary_key: next().as_deref() == Some("1"),
                    default: next(),
                    comment: next().filter(|c| !c.is_empty()),
                });
            }
        }
        Ok(Catalog {
            schemas,
            functions: self.functions().await?,
            search_path: self.current_database().await?.into_iter().collect(),
        })
    }

    /// The database unqualified names refer to on the metadata connection.
    async fn current_database(&self) -> Result<Option<String>, DbError> {
        Ok(self
            .rows_as("select database()", Asking::Never)
            .await?
            .into_iter()
            .next()
            .and_then(|r| r.into_iter().next().flatten()))
    }

    /// Stored functions of the user's databases, and built-in functions.
    async fn functions(&self) -> Result<Vec<super::catalog::FunctionInfo>, DbError> {
        use super::catalog::FunctionInfo;
        let sql = format!(
            "select r.routine_schema, r.routine_name, \
                 coalesce((select group_concat(concat(p.parameter_name, ' ', p.dtd_identifier) \
                                  order by p.ordinal_position separator ', ') \
                           from information_schema.parameters p \
                           where p.specific_schema = r.routine_schema \
                             and p.specific_name = r.specific_name \
                             and p.ordinal_position > 0), ''), \
                 r.dtd_identifier \
                 from information_schema.routines r \
                 where r.routine_type = 'FUNCTION' \
                   and r.routine_schema not in ({SYSTEM_DATABASES}) \
                 order by r.routine_name, r.routine_schema"
        );
        let rows = self.rows_as(&sql, Asking::Never).await?;
        let mut functions: Vec<FunctionInfo> = rows
            .into_iter()
            .map(|row| {
                let mut r = row.into_iter().map(Option::unwrap_or_default);
                let mut next = || r.next().unwrap_or_default();
                FunctionInfo {
                    schema: next(),
                    name: next(),
                    arguments: next(),
                    result: next(),
                }
            })
            .collect();
        functions.extend(BUILT_IN_FUNCTIONS.iter().map(|name| FunctionInfo {
            schema: String::new(),
            name: (*name).to_owned(),
            arguments: String::new(),
            result: String::new(),
        }));
        Ok(functions)
    }

    pub fn close(self) {
        let meta = self.meta.into_inner();
        tokio::spawn(async move {
            if let Err(err) = meta.conn.disconnect().await {
                tracing::debug!("closing the metadata connection: {err}");
            }
        });
        if let Some(exec) = self.exec.into_inner() {
            exec.close();
        }
    }
}

/// `MySQL 8.0.40` or `MariaDB 10.11.9` from `version()`.
fn version_label(version: &str) -> String {
    match version.split_once("-MariaDB") {
        Some((number, _)) => format!("MariaDB {number}"),
        None => format!("MySQL {version}"),
    }
}

/// A metadata value as text (the text protocol sends everything as bytes).
fn text(value: Value) -> Option<String> {
    match value {
        Value::NULL => None,
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        other => Some(other.as_sql(true)),
    }
}

/// Common built-in functions of MySQL and MariaDB, for completion.
const BUILT_IN_FUNCTIONS: &[&str] = &[
    "abs",
    "acos",
    "adddate",
    "addtime",
    "aes_decrypt",
    "aes_encrypt",
    "any_value",
    "ascii",
    "asin",
    "atan",
    "atan2",
    "avg",
    "benchmark",
    "bin",
    "bit_and",
    "bit_count",
    "bit_length",
    "bit_or",
    "bit_xor",
    "cast",
    "ceil",
    "ceiling",
    "char",
    "char_length",
    "character_length",
    "charset",
    "coalesce",
    "collation",
    "concat",
    "concat_ws",
    "connection_id",
    "conv",
    "convert",
    "convert_tz",
    "cos",
    "cot",
    "count",
    "crc32",
    "cume_dist",
    "curdate",
    "current_date",
    "current_role",
    "current_time",
    "current_timestamp",
    "current_user",
    "curtime",
    "database",
    "date",
    "date_add",
    "date_format",
    "date_sub",
    "datediff",
    "day",
    "dayname",
    "dayofmonth",
    "dayofweek",
    "dayofyear",
    "degrees",
    "dense_rank",
    "elt",
    "exp",
    "export_set",
    "extract",
    "field",
    "find_in_set",
    "first_value",
    "floor",
    "format",
    "found_rows",
    "from_base64",
    "from_days",
    "from_unixtime",
    "greatest",
    "group_concat",
    "hex",
    "hour",
    "if",
    "ifnull",
    "inet_aton",
    "inet_ntoa",
    "insert",
    "instr",
    "is_ipv4",
    "is_ipv6",
    "isnull",
    "json_array",
    "json_arrayagg",
    "json_contains",
    "json_contains_path",
    "json_extract",
    "json_insert",
    "json_keys",
    "json_length",
    "json_merge_patch",
    "json_object",
    "json_objectagg",
    "json_quote",
    "json_remove",
    "json_replace",
    "json_search",
    "json_set",
    "json_table",
    "json_type",
    "json_unquote",
    "json_valid",
    "lag",
    "last_day",
    "last_insert_id",
    "last_value",
    "lcase",
    "lead",
    "least",
    "left",
    "length",
    "ln",
    "load_file",
    "localtime",
    "localtimestamp",
    "locate",
    "log",
    "log10",
    "log2",
    "lower",
    "lpad",
    "ltrim",
    "make_set",
    "makedate",
    "maketime",
    "max",
    "md5",
    "microsecond",
    "mid",
    "min",
    "minute",
    "mod",
    "month",
    "monthname",
    "now",
    "nth_value",
    "ntile",
    "nullif",
    "oct",
    "octet_length",
    "ord",
    "percent_rank",
    "period_add",
    "period_diff",
    "pi",
    "position",
    "pow",
    "power",
    "quarter",
    "quote",
    "radians",
    "rand",
    "rank",
    "regexp_instr",
    "regexp_like",
    "regexp_replace",
    "regexp_substr",
    "release_lock",
    "repeat",
    "replace",
    "reverse",
    "right",
    "round",
    "row_count",
    "row_number",
    "rpad",
    "rtrim",
    "schema",
    "sec_to_time",
    "second",
    "session_user",
    "sha1",
    "sha2",
    "sign",
    "sin",
    "sleep",
    "soundex",
    "space",
    "sqrt",
    "std",
    "stddev",
    "stddev_pop",
    "stddev_samp",
    "str_to_date",
    "strcmp",
    "subdate",
    "substr",
    "substring",
    "substring_index",
    "subtime",
    "sum",
    "sysdate",
    "system_user",
    "tan",
    "time",
    "time_format",
    "time_to_sec",
    "timediff",
    "timestamp",
    "timestampadd",
    "timestampdiff",
    "to_base64",
    "to_days",
    "to_seconds",
    "trim",
    "truncate",
    "ucase",
    "uncompress",
    "unhex",
    "unix_timestamp",
    "upper",
    "user",
    "utc_date",
    "utc_time",
    "utc_timestamp",
    "uuid",
    "uuid_short",
    "var_pop",
    "var_samp",
    "variance",
    "version",
    "week",
    "weekday",
    "weekofyear",
    "year",
    "yearweek",
];

/// A referential action; `RESTRICT` is the same as the default `NO ACTION` in
/// `InnoDB` (and MariaDB reports it for foreign keys without one).
fn action(rule: &str) -> Option<String> {
    referential_action(rule).filter(|a| a != "restrict")
}

/// Routines from one row per parameter: name, type, result, parameter (empty
/// or null without parameters); the rows of one routine next to each other.
fn routines_from_rows(rows: Vec<Vec<Option<String>>>) -> Vec<Routine> {
    let mut routines: Vec<Routine> = Vec::new();
    for row in rows {
        let mut r = row.into_iter();
        let name = r.next().flatten().unwrap_or_default();
        let kind = if r.next().flatten().as_deref() == Some("PROCEDURE") {
            RoutineKind::Procedure
        } else {
            RoutineKind::Function
        };
        let result = r.next().flatten();
        let parameter = r.next().flatten().filter(|p| !p.is_empty());
        let routine = match routines.last_mut() {
            Some(last) if last.name == name && last.kind == kind => last,
            _ => {
                routines.push(Routine {
                    name,
                    kind,
                    arguments: String::new(),
                    result: (kind == RoutineKind::Function).then_some(result).flatten(),
                });
                routines.last_mut().expect("just pushed")
            }
        };
        if let Some(parameter) = parameter {
            if !routine.arguments.is_empty() {
                routine.arguments.push_str(", ");
            }
            routine.arguments.push_str(&parameter);
        }
    }
    routines
}

/// Triggers from rows of name, timing and event: one row per event (a MariaDB
/// trigger may have several), the rows of one trigger next to each other.
fn triggers_from_rows(rows: Vec<Vec<Option<String>>>) -> Vec<Trigger> {
    let mut grouped: Vec<(String, String, Vec<String>)> = Vec::new();
    for row in rows {
        let mut r = row.into_iter().map(Option::unwrap_or_default);
        let mut next = || r.next().unwrap_or_default();
        let (name, timing, event) = (next(), next(), next());
        match grouped.last_mut() {
            Some((last, _, events)) if *last == name => events.push(event),
            _ => grouped.push((name, timing, vec![event])),
        }
    }
    grouped
        .into_iter()
        .map(|(name, timing, events)| Trigger {
            name,
            timing: timing.to_ascii_lowercase(),
            events: super::trigger_events(events.iter().map(String::as_str)),
            statement: false,
            enabled: true,
        })
        .collect()
}

/// Constraints from one row per (constraint, column): name, type, column,
/// referenced schema (null when the same), table and column, delete and update
/// rule, check clause.
fn constraints_from_rows(rows: Vec<Vec<Option<String>>>) -> Vec<Constraint> {
    let mut constraints: Vec<Constraint> = Vec::new();
    for row in rows {
        let mut r = row.into_iter();
        let mut next = || r.next().flatten();
        let name = next().unwrap_or_default();
        let kind = match next().as_deref() {
            Some("PRIMARY KEY") => ConstraintKind::PrimaryKey,
            Some("FOREIGN KEY") => ConstraintKind::ForeignKey,
            Some("UNIQUE") => ConstraintKind::Unique,
            Some("CHECK") => ConstraintKind::Check,
            _ => continue,
        };
        let column = next();
        let referenced_schema = next();
        let referenced_table = next();
        let referenced_column = next();
        let on_delete = next();
        let on_update = next();
        let check = next();
        let constraint = match constraints.last_mut() {
            Some(c) if c.kind == kind && c.name.as_deref() == Some(name.as_str()) => c,
            _ => {
                constraints.push(Constraint {
                    name: Some(name),
                    kind,
                    columns: Vec::new(),
                    references: referenced_table.map(|table| ForeignKeyTarget {
                        schema: referenced_schema,
                        table,
                        columns: Vec::new(),
                        on_delete: on_delete.as_deref().and_then(action),
                        on_update: on_update.as_deref().and_then(action),
                    }),
                    definition: check,
                });
                constraints.last_mut().expect("just pushed")
            }
        };
        if let Some(column) = column {
            constraint.columns.push(column);
        }
        if let (Some(target), Some(column)) = (constraint.references.as_mut(), referenced_column) {
            target.columns.push(column);
        }
    }
    constraints
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PasswordSource;

    fn row(cells: &[Option<&str>]) -> Vec<Option<String>> {
        cells.iter().map(|c| c.map(str::to_owned)).collect()
    }

    #[test]
    fn groups_routine_rows() {
        let routines = routines_from_rows(vec![
            row(&[Some("f"), Some("FUNCTION"), Some("int"), Some("a int")]),
            row(&[Some("f"), Some("FUNCTION"), Some("int"), Some("b text")]),
            row(&[Some("f"), Some("PROCEDURE"), None, None]),
            row(&[Some("g"), Some("FUNCTION"), Some("text"), Some("")]),
        ]);
        let routine = |kind, arguments: &str, result: Option<&str>| Routine {
            name: "f".into(),
            kind,
            arguments: arguments.into(),
            result: result.map(Into::into),
        };
        assert_eq!(
            routines,
            vec![
                routine(RoutineKind::Function, "a int, b text", Some("int")),
                routine(RoutineKind::Procedure, "", None),
                Routine {
                    name: "g".into(),
                    ..routine(RoutineKind::Function, "", Some("text"))
                },
            ]
        );
    }

    #[test]
    fn groups_trigger_rows() {
        let triggers = triggers_from_rows(vec![
            row(&[Some("audit"), Some("AFTER"), Some("UPDATE")]),
            row(&[Some("audit"), Some("AFTER"), Some("INSERT")]),
            row(&[Some("stamp"), Some("BEFORE"), Some("INSERT")]),
        ]);
        assert_eq!(
            triggers,
            vec![
                Trigger {
                    name: "audit".into(),
                    timing: "after".into(),
                    events: vec!["insert".into(), "update".into()],
                    statement: false,
                    enabled: true,
                },
                Trigger {
                    name: "stamp".into(),
                    timing: "before".into(),
                    events: vec!["insert".into()],
                    statement: false,
                    enabled: true,
                },
            ]
        );
    }

    #[test]
    fn groups_constraint_rows() {
        let none = None;
        let rows = vec![
            row(&[
                Some("PRIMARY"),
                Some("PRIMARY KEY"),
                Some("a"),
                none,
                none,
                none,
                none,
                none,
                none,
            ]),
            row(&[
                Some("PRIMARY"),
                Some("PRIMARY KEY"),
                Some("b"),
                none,
                none,
                none,
                none,
                none,
                none,
            ]),
            row(&[
                Some("fk"),
                Some("FOREIGN KEY"),
                Some("x"),
                Some("other"),
                Some("t"),
                Some("id"),
                Some("CASCADE"),
                Some("RESTRICT"),
                none,
            ]),
            row(&[
                Some("price"),
                Some("CHECK"),
                none,
                none,
                none,
                none,
                none,
                none,
                Some("(`price` > 0)"),
            ]),
            row(&[
                Some("odd"),
                Some("SOMETHING"),
                none,
                none,
                none,
                none,
                none,
                none,
                none,
            ]),
        ];
        let constraints = constraints_from_rows(rows);
        assert_eq!(constraints.len(), 3);
        assert_eq!(constraints[0].kind, ConstraintKind::PrimaryKey);
        assert_eq!(constraints[0].columns, ["a", "b"]);
        assert_eq!(
            constraints[1].references,
            Some(ForeignKeyTarget {
                schema: Some("other".into()),
                table: "t".into(),
                columns: vec!["id".into()],
                on_delete: Some("cascade".into()),
                on_update: None,
            })
        );
        assert_eq!(constraints[1].columns, ["x"]);
        assert_eq!(constraints[2].definition.as_deref(), Some("(`price` > 0)"));
        assert_eq!(constraints[2].columns, Vec::<String>::new());
    }

    fn config() -> MysqlConfig {
        MysqlConfig {
            host: "db".into(),
            port: 3307,
            database: Some("shop".into()),
            user: "me".into(),
            ssl_mode: SslMode::Require,
            password: PasswordSource::Keyring,
        }
    }

    #[test]
    fn options_carry_settings_and_password() {
        let opts = opts(&config(), Some("pw"), false, Some("shop"), true);
        assert_eq!(opts.ip_or_hostname(), "db");
        assert_eq!(opts.tcp_port(), 3307);
        assert_eq!(opts.user(), Some("me"));
        assert_eq!(opts.pass(), Some("pw"));
        assert_eq!(opts.db_name(), Some("shop"));
        assert!(opts.ssl_opts().is_some());
        assert!(!opts.prefer_socket());
        // Only tokens go as cleartext, and only through TLS.
        assert!(!opts.enable_cleartext_plugin());
        assert!(super::opts(&config(), Some("t"), true, None, true).enable_cleartext_plugin());
        assert!(!super::opts(&config(), Some("t"), true, None, false).enable_cleartext_plugin());
        let plain = super::opts(&config(), None, false, None, false);
        assert_eq!(plain.pass(), None);
        assert_eq!(plain.db_name(), None);
        assert!(plain.ssl_opts().is_none());
    }

    #[test]
    fn syntax_errors_point_at_the_text_mysql_names() {
        let message = |near: &str, line: usize| {
            format!(
                "You have an error in your SQL syntax; check the manual that corresponds to \
                 your MySQL server version for the right syntax to use near '{near}' at line {line}"
            )
        };
        let sql = "select ä, * frm t";
        assert_eq!(syntax_position(&message("frm t", 1), sql), sql.find("frm"));
        let sql = "select 1,\n  2 frm t frm u";
        assert_eq!(
            syntax_position(&message("frm u", 2), sql),
            sql.find("frm u")
        );
        assert_eq!(syntax_position(&message("", 1), "select 1 + "), Some(10));
        assert_eq!(syntax_position("Table 'x' doesn't exist", "select"), None);
        assert_eq!(syntax_position(&message("nowhere", 1), "select"), None);
        assert_eq!(syntax_position(&message("x", 9), "select x"), None);
    }

    #[test]
    fn literals_and_identifiers_are_quoted() {
        assert_eq!(literal("a'b"), "convert(X'612762' using utf8mb4)");
        assert_eq!(quote_ident("we`ird"), "`we``ird`");
        assert_eq!(use_sql("shop"), "use `shop`");
    }

    #[test]
    fn version_labels() {
        assert_eq!(version_label("8.0.40"), "MySQL 8.0.40");
        assert_eq!(version_label("10.11.9-MariaDB-ubu2204"), "MariaDB 10.11.9");
        assert_eq!(text(Value::NULL), None);
        assert_eq!(text(Value::Int(3)).as_deref(), Some("3"));
        assert!(BUILT_IN_FUNCTIONS.is_sorted());
    }

    #[tokio::test]
    async fn unreachable_server_gives_readable_error() {
        let config = MysqlConfig {
            host: "127.0.0.1".into(),
            port: 1, // Nothing listens on port 1.
            ssl_mode: SslMode::Disable,
            ..config()
        };
        let Err(err) = MySession::connect(&config, &None.into(), Asking::User).await else {
            panic!("connecting to port 1 should fail");
        };
        assert!(
            err.message.to_lowercase().contains("refused")
                || err.message.to_lowercase().contains("connect"),
            "{err}"
        );
        assert!(!err.auth_failed);
        // Nothing to kill: no-op.
        assert!(Killer::new(None.into()).kill(Asking::User).await);
    }
}
