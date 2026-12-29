//! PostgreSQL sessions via `tokio-postgres`.

use super::pg_exec::PgExec;
use super::result::{CellValues, ExecError, Outcome, Page, Problem, Severity, command_of};
use super::watch::TransactionWatch;
use super::{
    Asking, Column, ConnectError, Constraint, ConstraintKind, Credentials, DbError,
    ForeignKeyTarget, Index, Relation, RelationKind, Routine, RoutineKind, Sequence,
    TransactionState, Trigger,
};
use crate::config::{PostgresConfig, SslMode};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_postgres::{CancelToken, Client};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub struct PgSession {
    client: Client,
    connection: JoinHandle<()>,
    config: PostgresConfig,
    credentials: Credentials,
    /// The execution connection, opened on first use and separate from the one
    /// used for metadata, so browsing works while a result is open or a query runs.
    exec: tokio::sync::Mutex<Option<PgExec>>,
    cancel: Arc<Mutex<Option<CancelToken>>>,
    /// The connection's default schema (first in `search_path`).
    default_schema: Mutex<Option<String>>,
    /// The default changed: set it on the execution connection before it runs
    /// the next statement (until then a `SET search_path` of the user's stays).
    /// Cleared only once the `SET` succeeded (see `sync_search_path`).
    exec_path_stale: std::sync::atomic::AtomicBool,
    /// The default was set inside a transaction block, where `SET` is undone
    /// by a rollback: set it again once the transaction has ended.
    exec_path_provisional: std::sync::atomic::AtomicBool,
    /// Counts execution connections opened: a transaction lives on one.
    exec_generation: std::sync::atomic::AtomicU64,
    /// Whether a transaction lives on the execution connection (lost with it).
    watch: TransactionWatch,
}

/// The statement that makes `schema` the default (`None`: the server default).
#[must_use]
pub fn search_path_sql(schema: Option<&str>) -> String {
    match schema {
        Some("public") => "set search_path to public".to_owned(),
        Some(schema) => format!(
            "set search_path to \"{}\", public",
            schema.replace('"', "\"\"")
        ),
        None => "set search_path to default".to_owned(),
    }
}

/// Phrases a `tokio-postgres` error for users: the server's message when there
/// is one, otherwise the error and its causes (e.g. "connection refused").
pub(super) fn describe(err: &tokio_postgres::Error) -> DbError {
    if let Some(db) = err.as_db_error() {
        let mut message = db.message().to_owned();
        if let Some(detail) = db.detail() {
            let _ = write!(message, " ({detail})");
        }
        return DbError(message);
    }
    let mut message = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !message.contains(&text) {
            let _ = write!(message, ": {text}");
        }
        source = cause.source();
    }
    DbError(message)
}

/// Whether a failed connect was about the password: the server rejected it
/// (`28P01`, invalid password) or asked for one while none was given.
fn auth_failed(err: &tokio_postgres::Error) -> bool {
    if let Some(db) = err.as_db_error() {
        return db.code() == &tokio_postgres::error::SqlState::INVALID_PASSWORD;
    }
    std::error::Error::source(err).is_some_and(|cause| cause.to_string() == "password missing")
}

/// Whether the server rejected the login itself. Besides passwords these are
/// external methods such as PAM or LDAP, which PostgreSQL reports as `28000`.
/// So it does for a missing `pg_hba.conf` entry or a role that may not log in,
/// where no token helps: the source routine (never translated) tells them apart.
/// Servers and proxies that name none get the benefit of the doubt.
fn login_rejected(err: &tokio_postgres::Error) -> bool {
    use tokio_postgres::error::SqlState;
    auth_failed(err)
        || err.as_db_error().is_some_and(|db| {
            db.code() == &SqlState::INVALID_AUTHORIZATION_SPECIFICATION
                && db.routine().is_none_or(|routine| routine == "auth_failed")
        })
}

/// Phrases a failed connect, keeping whether it was about the password.
fn describe_connect(err: &tokio_postgres::Error) -> ConnectError {
    ConnectError {
        message: describe(err).0,
        auth_failed: auth_failed(err),
        login_rejected: login_rejected(err),
    }
}

/// Turns a failed prepare into a problem with the statement, or an error when the
/// failure is not about the statement (connection, resources, shutdown).
fn classify(err: &tokio_postgres::Error, sql: &str) -> Result<Option<Problem>, DbError> {
    let Some(db) = err.as_db_error() else {
        return Err(describe(err));
    };
    let code = db.code().code();
    if ["08", "53", "57", "58", "XX"]
        .iter()
        .any(|class| code.starts_with(class))
    {
        return Err(describe(err));
    }
    let located = super::pg_exec::exec_error(err, sql);
    Ok(Some(Problem {
        message: located.message,
        position: located.position,
        severity: if code == "42601" {
            Severity::Error
        } else {
            Severity::Warning
        },
    }))
}

fn pg_config(config: &PostgresConfig, password: Option<&str>) -> tokio_postgres::Config {
    let mut pg = tokio_postgres::Config::new();
    pg.host(&config.host)
        .port(config.port)
        .dbname(&config.database)
        .user(&config.user)
        .application_name("querymoon")
        .connect_timeout(CONNECT_TIMEOUT)
        .ssl_mode(match config.ssl_mode {
            SslMode::Disable => tokio_postgres::config::SslMode::Disable,
            SslMode::Prefer => tokio_postgres::config::SslMode::Prefer,
            SslMode::Require => tokio_postgres::config::SslMode::Require,
        });
    if let Some(password) = password {
        pg.password(password);
    }
    pg
}

/// TLS like libpq's `prefer`/`require`: encrypted, but certificates are not
/// verified (`verify-full` is backlog).
pub(super) fn tls() -> Result<postgres_native_tls::MakeTlsConnector, DbError> {
    let connector = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .map_err(|e| DbError(format!("cannot set up TLS: {e}")))?;
    Ok(postgres_native_tls::MakeTlsConnector::new(connector))
}

impl PgSession {
    async fn open(
        config: &PostgresConfig,
        credentials: &Credentials,
        asking: Asking,
        notices: tokio::sync::watch::Receiver<Option<super::MessageSink>>,
    ) -> Result<(Client, JoinHandle<()>), ConnectError> {
        let mut attempt = credentials.first(asking).await?;
        let (client, mut connection) = loop {
            let connected = pg_config(config, attempt.password()).connect(tls()?).await;
            match connected {
                Ok(connected) => break connected,
                Err(err) => {
                    let err = describe_connect(&err);
                    attempt = credentials.after(attempt, err, asking).await?;
                }
            }
        };
        let connection = tokio::spawn(async move {
            while let Some(message) = std::future::poll_fn(|cx| connection.poll_message(cx)).await {
                match message {
                    Ok(tokio_postgres::AsyncMessage::Notice(notice)) => {
                        let sink = notices.borrow().clone();
                        if let Some(send) = sink {
                            let mut text = notice.message().to_owned();
                            if let Some(detail) = notice.detail() {
                                let _ = write!(text, "\nDETAIL: {detail}");
                            }
                            if let Some(hint) = notice.hint() {
                                let _ = write!(text, "\nHINT: {hint}");
                            }
                            send(notice.severity().into(), text);
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!("postgres connection ended: {err}");
                        break;
                    }
                }
            }
        });
        Ok((client, connection))
    }

    pub async fn connect(
        config: &PostgresConfig,
        credentials: &Credentials,
        asking: Asking,
    ) -> Result<Self, ConnectError> {
        let (client, connection) = Self::open(
            config,
            credentials,
            asking,
            tokio::sync::watch::channel(None).1,
        )
        .await?;
        if let Some(schema) = &config.default_schema {
            client
                .batch_execute(&search_path_sql(Some(schema)))
                .await
                .map_err(|e| describe(&e))?;
        }
        Ok(Self {
            client,
            connection,
            config: config.clone(),
            credentials: credentials.clone(),
            exec: tokio::sync::Mutex::new(None),
            cancel: Arc::new(Mutex::new(None)),
            default_schema: Mutex::new(config.default_schema.clone()),
            exec_path_stale: std::sync::atomic::AtomicBool::new(false),
            exec_path_provisional: std::sync::atomic::AtomicBool::new(false),
            exec_generation: std::sync::atomic::AtomicU64::new(0),
            watch: TransactionWatch::default(),
        })
    }

    pub(super) fn schema(&self) -> Option<String> {
        self.default_schema
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Changes the default schema: at once on the metadata connection, on the
    /// execution connection before its next statement.
    pub async fn set_default_schema(&self, schema: Option<String>) -> Result<(), DbError> {
        self.client
            .batch_execute(&search_path_sql(schema.as_deref()))
            .await
            .map_err(|e| describe(&e))?;
        *self
            .default_schema
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = schema;
        self.exec_path_stale
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// Handle that cancels the query running on the execution connection.
    pub fn cancel_slot(&self) -> Arc<Mutex<Option<CancelToken>>> {
        Arc::clone(&self.cancel)
    }

    /// Forgets a lost execution connection; a transaction open on it is lost.
    fn drop_lost(&self, exec: &mut Option<PgExec>) {
        if let Some(old) = exec.take() {
            old.close();
        }
        self.watch.connection_lost();
    }

    /// After a command on the execution connection failed: if the connection
    /// is gone, forgets it, and a lost transaction becomes the error. When the
    /// command was a commit (`commit`), the transaction is not lost but its
    /// outcome unknown ([`super::COMMIT_OUTCOME_UNKNOWN`]): the server may
    /// have committed before the connection went.
    async fn check_lost<E: From<DbError>>(
        &self,
        exec: &mut Option<PgExec>,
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

    /// After a statement of a run succeeded: keeps the watch current when it
    /// may have begun or ended a transaction, so a loss later in the same run
    /// is told right (#103). `tokio-postgres` does not expose the protocol's
    /// transaction status, so the state is probed, but only after transaction
    /// control statements: no other statement opens or ends a transaction
    /// block (a failed statement leaves it open, procedures and `DO` cannot
    /// end one that is open, nor leave one open), so other statements cost no
    /// round trip. If the probe fails, the command decides
    /// ([`TransactionWatch::ran`]).
    async fn track(&self, exec: &mut PgExec, command: &str) {
        if !matches!(
            command,
            "BEGIN" | "START" | "COMMIT" | "END" | "ROLLBACK" | "ABORT" | "PREPARE"
        ) {
            return;
        }
        match exec.transaction_state().await {
            Ok(state) => self.watch.observed(state),
            Err(_) => self.watch.ran(command),
        }
    }

    /// Opens the execution connection if it is not open (or was lost). Refuses
    /// while a transaction lost with the old one is not rolled back, so nothing
    /// runs as if that transaction were still open.
    async fn ensure_exec(&self, exec: &mut Option<PgExec>) -> Result<(), DbError> {
        if exec.as_ref().is_none_or(PgExec::is_closed) {
            self.drop_lost(exec);
            self.watch.refuse()?;
            let (messages, notices) = tokio::sync::watch::channel(None);
            let (client, connection) =
                Self::open(&self.config, &self.credentials, Asking::User, notices)
                    .await
                    .map_err(DbError::from)?;
            // A fresh connection gets the current default. Cleared before the
            // default is read, so a change meanwhile marks it stale again; if
            // the `SET` fails, the connection is not kept and the next
            // statement opens (and sets) a new one.
            self.exec_path_stale
                .store(false, std::sync::atomic::Ordering::SeqCst);
            self.exec_path_provisional
                .store(false, std::sync::atomic::Ordering::SeqCst);
            if let Some(schema) = self.schema() {
                client
                    .batch_execute(&search_path_sql(Some(&schema)))
                    .await
                    .map_err(|e| describe(&e))?;
            }
            let fresh = PgExec::new(client, connection, messages);
            self.exec_generation
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.cancel.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(fresh.cancel_token());
            *exec = Some(fresh);
        }
        Ok(())
    }

    pub async fn prepare_execution(&self) -> Result<(), DbError> {
        self.ensure_exec(&mut *self.exec.lock().await).await
    }

    /// Brings the execution connection's `search_path` up to the default
    /// chosen in the tree, before it runs a statement. `SET` is transactional
    /// in PostgreSQL (there is no form that survives a rollback), so it is only
    /// done for good outside a transaction block:
    ///
    /// - no transaction: set it; done once that succeeded;
    /// - open transaction: set it, so the transaction's statements use it, but
    ///   set it again once the transaction has ended (a rollback undoes it);
    /// - failed transaction: the server refuses every statement, so leave it
    ///   for after the rollback.
    ///
    /// The flags are only cleared once the `SET` was applied, so a failed
    /// attempt is retried before the next statement.
    async fn sync_search_path(&self, exec: &mut PgExec) -> Result<(), ExecError> {
        use std::sync::atomic::Ordering::SeqCst;
        // Taken (not just read), so a change while this runs marks it again.
        let changed = self.exec_path_stale.swap(false, SeqCst);
        let provisional = self.exec_path_provisional.load(SeqCst);
        if !changed && !provisional {
            return Ok(());
        }
        let keep_stale = || {
            if changed {
                self.exec_path_stale.store(true, SeqCst);
            }
        };
        let tx = match exec.transaction_state().await {
            Ok(tx) => tx,
            Err(err) => {
                keep_stale();
                return Err(err.into());
            }
        };
        let durable = match tx {
            // (The connection itself never reports a lost transaction.)
            TransactionState::Failed | TransactionState::Lost => {
                keep_stale();
                return Ok(());
            }
            // Already set in this transaction: a `SET` of the user's since
            // then stays until it ends.
            TransactionState::Active if !changed => return Ok(()),
            TransactionState::Active => false,
            TransactionState::Idle => true,
        };
        if let Err(err) = exec.batch(&search_path_sql(self.schema().as_deref())).await {
            keep_stale();
            return Err(err.into());
        }
        self.exec_path_provisional.store(!durable, SeqCst);
        Ok(())
    }

    /// Which execution connection is open (changes when it is replaced).
    pub fn exec_generation(&self) -> u64 {
        self.exec_generation
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Runs an `UPDATE` on execution connection `generation` only: never on a
    /// new one opened meanwhile (a transaction begun on the old one is gone).
    pub async fn update(&self, sql: &str, generation: u64) -> Result<u64, ExecError> {
        let mut exec = self.exec.lock().await;
        let lost = || ExecError::new("the connection to the server was lost");
        if self.exec_generation() != generation {
            return Err(lost());
        }
        let Some(open) = exec.as_mut().filter(|e| !e.is_closed()) else {
            self.drop_lost(&mut exec);
            return Err(lost());
        };
        let result = async {
            self.sync_search_path(open).await?;
            open.execute(sql, 1, CellValues::Clipped, None).await
        }
        .await;
        if result.is_err() {
            self.check_lost::<ExecError>(&mut exec, false).await?;
        }
        match result? {
            Outcome::Done {
                rows_affected: Some(n),
                ..
            } => Ok(n),
            _ => Err(ExecError::new("not an UPDATE statement")),
        }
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
        let Some(exec) = guard.as_mut() else {
            return Err(ExecError::new("no execution connection"));
        };
        let result = async {
            self.sync_search_path(exec).await?;
            exec.execute(sql, page_size, values, messages).await
        }
        .await;
        let command = command_of(sql);
        if result.is_ok() {
            self.track(exec, &command).await;
        } else {
            // Failed because the connection was lost: with a transaction, that
            // is what the user needs to know (a typed commit: that its outcome
            // is unknown).
            let commit = matches!(command.as_str(), "COMMIT" | "END");
            self.check_lost::<ExecError>(&mut guard, commit).await?;
        }
        result
    }

    /// The transaction state of the execution connection: idle when it is not
    /// open, lost when it was lost with a transaction (until rolled back).
    pub async fn transaction_state(&self) -> Result<TransactionState, DbError> {
        let mut guard = self.exec.lock().await;
        if let Some(exec) = guard.as_mut().filter(|e| !e.is_closed()) {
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
    /// execution connection, closing its open result first. While a
    /// transaction is lost only `rollback` works (it just forgets it).
    ///
    /// The default schema is brought up to date around it: before, so a
    /// `begin` finds it set for good while the connection is still idle; after,
    /// so a commit or rollback that ended a transaction it was only set in
    /// leaves it set for good at once. (With auto-commit off the app begins a
    /// transaction before every run, so no statement would run outside one.)
    /// A failure there does not fail the transaction statement: the default
    /// stays marked and is tried again before the next statement.
    pub async fn transaction(&self, sql: &str) -> Result<(), DbError> {
        let mut exec = self.exec.lock().await;
        if let Some(lost) = self.watch.end_lost(sql) {
            return lost;
        }
        self.ensure_exec(&mut exec).await?;
        let Some(open) = exec.as_mut() else {
            return Err(DbError("no execution connection".into()));
        };
        self.sync_search_path_quietly(open).await;
        match open.batch(sql).await {
            Ok(()) => {
                self.watch.ended_or_begun(sql);
                self.sync_search_path_quietly(open).await;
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

    async fn sync_search_path_quietly(&self, exec: &mut PgExec) {
        if let Err(err) = self.sync_search_path(exec).await {
            tracing::debug!("default schema not applied yet: {}", err.message);
        }
    }

    pub async fn close_result(&self) {
        if let Some(exec) = self.exec.lock().await.as_mut() {
            exec.close_result().await;
        }
    }

    pub async fn fetch(&self, page_size: usize) -> Result<Page, DbError> {
        let mut guard = self.exec.lock().await;
        let Some(exec) = guard.as_mut() else {
            return Err(DbError("nothing has been executed yet".into()));
        };
        let page = exec.fetch(page_size).await;
        if page.is_err() {
            self.check_lost::<DbError>(&mut guard, false).await?;
        }
        page
    }

    pub(super) async fn strings(
        &self,
        sql: &str,
        params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
    ) -> Result<Vec<tokio_postgres::Row>, DbError> {
        self.client
            .query(sql, params)
            .await
            .map_err(|e| describe(&e))
    }

    /// Names of the table columns with the given oids and numbers.
    pub async fn source_columns(
        &self,
        origins: &[Option<super::ColumnOrigin>],
    ) -> Result<Vec<Option<super::SourceColumn>>, DbError> {
        use super::ColumnOrigin;
        let mut tables: Vec<u32> = origins
            .iter()
            .filter_map(|o| match o {
                Some(ColumnOrigin::Oid { table, .. }) => Some(*table),
                _ => None,
            })
            .collect();
        tables.sort_unstable();
        tables.dedup();
        let mut names = std::collections::HashMap::new();
        if !tables.is_empty() {
            let rows = self
                .strings(
                    "select c.oid, n.nspname::text, c.relname::text, a.attnum, a.attname::text \
                     from pg_catalog.pg_attribute a \
                     join pg_catalog.pg_class c on c.oid = a.attrelid \
                     join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                     where c.oid = any($1) and a.attnum > 0 and not a.attisdropped",
                    &[&tables],
                )
                .await?;
            for row in &rows {
                names.insert(
                    (row.get::<_, u32>(0), row.get::<_, i16>(3)),
                    super::SourceColumn {
                        schema: row.get(1),
                        table: row.get(2),
                        column: row.get(4),
                    },
                );
            }
        }
        Ok(origins
            .iter()
            .map(|origin| match origin {
                Some(ColumnOrigin::Oid { table, column }) => names.get(&(*table, *column)).cloned(),
                _ => None,
            })
            .collect())
    }

    pub async fn check(&self, sql: &str) -> Result<Option<Problem>, DbError> {
        if let Some(refusal) = super::pg_exec::copy_refusal(sql) {
            return Ok(Some(Problem {
                message: refusal.message,
                position: refusal.position,
                severity: Severity::Error,
            }));
        }
        match self.client.prepare(sql).await {
            Ok(_) => Ok(None),
            Err(err) => classify(&err, sql),
        }
    }

    pub async fn catalog(&self) -> Result<super::catalog::Catalog, DbError> {
        use super::catalog::{Catalog, ColumnInfo, RelationInfo, SchemaCatalog};
        let mut schemas: Vec<SchemaCatalog> = self
            .schemas()
            .await?
            .into_iter()
            .map(|name| SchemaCatalog {
                name,
                relations: Vec::new(),
            })
            .collect();
        let rows = self
            .strings(
                "select n.nspname::text, c.relname::text, c.relkind::text, \
                 obj_description(c.oid, 'pg_class'), a.attname::text, \
                 format_type(a.atttypid, a.atttypmod), not a.attnotnull, \
                 coalesce(a.attnum = any(i.indkey), false), \
                 pg_get_expr(d.adbin, d.adrelid), col_description(c.oid, a.attnum) \
                 from pg_catalog.pg_class c \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 left join pg_catalog.pg_attribute a \
                   on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped \
                 left join pg_catalog.pg_index i on i.indrelid = c.oid and i.indisprimary \
                 left join pg_catalog.pg_attrdef d on d.adrelid = c.oid and d.adnum = a.attnum \
                 where c.relkind in ('r', 'p', 'f', 'v', 'm') \
                   and n.nspname not like 'pg\\_%' and n.nspname <> 'information_schema' \
                 order by n.nspname, c.relname, a.attnum",
                &[],
            )
            .await?;
        for row in &rows {
            let schema_name: String = row.get(0);
            let relation_name: String = row.get(1);
            let Some(schema) = schemas.iter_mut().find(|s| s.name == schema_name) else {
                continue;
            };
            if schema
                .relations
                .last()
                .is_none_or(|r| r.name != relation_name)
            {
                let kind: String = row.get(2);
                schema.relations.push(RelationInfo {
                    name: relation_name,
                    kind: if matches!(kind.as_str(), "v" | "m") {
                        RelationKind::View
                    } else {
                        RelationKind::Table
                    },
                    comment: row.get(3),
                    columns: Vec::new(),
                });
            }
            let column: Option<String> = row.get(4);
            if let (Some(name), Some(relation)) = (column, schema.relations.last_mut()) {
                relation.columns.push(ColumnInfo {
                    name,
                    data_type: row.get::<_, Option<String>>(5).unwrap_or_default(),
                    nullable: row.get::<_, Option<bool>>(6).unwrap_or(true),
                    primary_key: row.get(7),
                    default: row.get(8),
                    comment: row.get(9),
                });
            }
        }
        Ok(Catalog {
            schemas,
            functions: self.functions().await?,
            search_path: self.search_path().await?,
        })
    }

    /// Callable functions (user schemas and `pg_catalog`, without internal ones).
    async fn functions(&self) -> Result<Vec<super::catalog::FunctionInfo>, DbError> {
        use super::catalog::FunctionInfo;
        Ok(self
            .strings(
                "select n.nspname::text, p.proname::text, \
                 pg_get_function_identity_arguments(p.oid), \
                 coalesce(pg_get_function_result(p.oid), '') \
                 from pg_catalog.pg_proc p \
                 join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
                 where p.prokind in ('f', 'a', 'w') \
                   and (n.nspname = 'pg_catalog' \
                        or (n.nspname not like 'pg\\_%' and n.nspname <> 'information_schema')) \
                   and not ('internal'::regtype::oid = any(p.proargtypes)) \
                   and not ('cstring'::regtype::oid = any(p.proargtypes)) \
                   and p.prorettype not in ('internal'::regtype, 'trigger'::regtype, \
                        'cstring'::regtype, \
                        'event_trigger'::regtype, 'language_handler'::regtype, \
                        'fdw_handler'::regtype, 'index_am_handler'::regtype, \
                        'table_am_handler'::regtype, 'tsm_handler'::regtype) \
                 order by p.proname, n.nspname",
                &[],
            )
            .await?
            .iter()
            .filter_map(|r| {
                Some(FunctionInfo {
                    schema: r.get(0),
                    name: r.get(1),
                    // Null when the function was dropped while the query ran.
                    arguments: r.get::<_, Option<String>>(2)?,
                    result: r.get(3),
                })
            })
            .collect())
    }

    async fn search_path(&self) -> Result<Vec<String>, DbError> {
        Ok(self
            .strings("select current_schemas(false)::text[]", &[])
            .await?
            .first()
            .map_or_else(Vec::new, |r| r.get(0)))
    }

    pub async fn server_version(&self) -> Result<String, DbError> {
        let rows = self.strings("show server_version", &[]).await?;
        let version: String = rows.first().map_or_else(String::new, |r| r.get(0));
        Ok(format!("PostgreSQL {version}"))
    }

    pub async fn databases(&self) -> Result<Vec<String>, DbError> {
        let rows = self
            .strings(
                "select datname::text from pg_catalog.pg_database \
                 where datallowconn and not datistemplate order by datname",
                &[],
            )
            .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    pub async fn schemas(&self) -> Result<Vec<String>, DbError> {
        let rows = self
            .strings(
                "select nspname::text from pg_catalog.pg_namespace \
                 where nspname not like 'pg\\_%' and nspname <> 'information_schema' \
                 order by nspname",
                &[],
            )
            .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    pub async fn relations(&self, schema: &str) -> Result<Vec<Relation>, DbError> {
        let rows = self
            .strings(
                "select c.relname::text, c.relkind::text from pg_catalog.pg_class c \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = $1 and c.relkind in ('r', 'p', 'f', 'v', 'm') \
                 order by c.relname",
                &[&schema],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                let kind: String = r.get(1);
                Relation {
                    name: r.get(0),
                    kind: if matches!(kind.as_str(), "v" | "m") {
                        RelationKind::View
                    } else {
                        RelationKind::Table
                    },
                    indexable: matches!(kind.as_str(), "r" | "p" | "m"),
                    materialized: kind == "m",
                }
            })
            .collect())
    }

    pub async fn routines(&self, schema: &str) -> Result<Vec<Routine>, DbError> {
        let rows = self
            .strings(
                "select p.proname::text, p.prokind = 'p', \
                 pg_catalog.pg_get_function_identity_arguments(p.oid), \
                 pg_catalog.pg_get_function_result(p.oid) \
                 from pg_catalog.pg_proc p \
                 join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
                 where n.nspname = $1 \
                 order by p.proname, 3",
                &[&schema],
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                let procedure: bool = r.get(1);
                Some(Routine {
                    name: r.get(0),
                    kind: if procedure {
                        RoutineKind::Procedure
                    } else {
                        RoutineKind::Function
                    },
                    // Null when the routine was dropped while the query ran.
                    arguments: r.get::<_, Option<String>>(2)?,
                    result: if procedure { None } else { r.get(3) },
                })
            })
            .collect())
    }

    pub async fn sequences(&self, schema: &str) -> Result<Vec<Sequence>, DbError> {
        let rows = self
            .strings(
                "select c.relname::text, pg_catalog.format_type(s.seqtypid, null) \
                 from pg_catalog.pg_sequence s \
                 join pg_catalog.pg_class c on c.oid = s.seqrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = $1 \
                 order by c.relname",
                &[&schema],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Sequence {
                name: r.get(0),
                data_type: Some(r.get(1)),
            })
            .collect())
    }

    pub async fn triggers(&self, schema: &str, relation: &str) -> Result<Vec<Trigger>, DbError> {
        let rows = self
            .strings(
                "select t.tgname::text, t.tgtype::int, t.tgenabled::text \
                 from pg_catalog.pg_trigger t \
                 join pg_catalog.pg_class c on c.oid = t.tgrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = $1 and c.relname = $2 and not t.tgisinternal \
                 order by t.tgname",
                &[&schema, &relation],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                // `O` (origin) and `A` (always) fire in ordinary sessions; `D`
                // never, `R` only in replicas.
                let enabled: String = r.get(2);
                trigger(r.get(0), r.get(1), matches!(enabled.as_str(), "O" | "A"))
            })
            .collect())
    }

    pub async fn columns(&self, schema: &str, relation: &str) -> Result<Vec<Column>, DbError> {
        let rows = self
            .strings(
                "select a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod), \
                 not a.attnotnull, \
                 exists (select 1 from pg_catalog.pg_index i \
                         where i.indrelid = c.oid and i.indisprimary and a.attnum = any(i.indkey)), \
                 exists (select 1 from pg_catalog.pg_constraint f \
                         where f.conrelid = c.oid and f.contype = 'f' and a.attnum = any(f.conkey)) \
                 from pg_catalog.pg_attribute a \
                 join pg_catalog.pg_class c on c.oid = a.attrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = $1 and c.relname = $2 and a.attnum > 0 and not a.attisdropped \
                 order by a.attnum",
                &[&schema, &relation],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Column {
                name: r.get(0),
                data_type: r.get(1),
                nullable: r.get(2),
                primary_key: r.get(3),
                foreign_key: r.get(4),
            })
            .collect())
    }

    pub async fn constraints(
        &self,
        schema: &str,
        relation: &str,
    ) -> Result<Vec<Constraint>, DbError> {
        // Not-null constraints (`n`, PostgreSQL 18) show on the columns. A
        // foreign key to a partitioned table has a child row per referenced
        // partition on the same table: only its root is shown (a partition's
        // keys inherited from its parent table are kept).
        let rows = self
            .strings(
                "select con.conname::text, con.contype::text, \
                 array(select a.attname::text from unnest(con.conkey) with ordinality k(num, ord) \
                       join pg_catalog.pg_attribute a \
                         on a.attrelid = con.conrelid and a.attnum = k.num order by k.ord), \
                 nullif(fn.nspname::text, n.nspname::text), fc.relname::text, \
                 array(select a.attname::text from unnest(con.confkey) with ordinality k(num, ord) \
                       join pg_catalog.pg_attribute a \
                         on a.attrelid = con.confrelid and a.attnum = k.num order by k.ord), \
                 con.confdeltype::text, con.confupdtype::text, \
                 pg_catalog.pg_get_constraintdef(con.oid, true) \
                 from pg_catalog.pg_constraint con \
                 join pg_catalog.pg_class c on c.oid = con.conrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 left join pg_catalog.pg_class fc on fc.oid = con.confrelid \
                 left join pg_catalog.pg_namespace fn on fn.oid = fc.relnamespace \
                 where n.nspname = $1 and c.relname = $2 and con.contype in ('p', 'f', 'u', 'c', 'x') \
                 and not exists (select 1 from pg_catalog.pg_constraint p \
                                 where p.oid = con.conparentid and p.conrelid = con.conrelid) \
                 order by con.conname",
                &[&schema, &relation],
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                let kind = match r.get::<_, String>(1).as_str() {
                    "p" => ConstraintKind::PrimaryKey,
                    "f" => ConstraintKind::ForeignKey,
                    "u" => ConstraintKind::Unique,
                    "c" => ConstraintKind::Check,
                    "x" => ConstraintKind::Exclusion,
                    _ => return None,
                };
                let table: Option<String> = r.get(4);
                let references = table.map(|table| ForeignKeyTarget {
                    schema: r.get(3),
                    table,
                    columns: r.get(5),
                    on_delete: action(&r.get::<_, String>(6)),
                    on_update: action(&r.get::<_, String>(7)),
                });
                // Null when the constraint was dropped while the query ran.
                let definition: String = r.get::<_, Option<String>>(8)?;
                let definition = match kind {
                    ConstraintKind::Check => definition.strip_prefix("CHECK "),
                    ConstraintKind::Exclusion => definition.strip_prefix("EXCLUDE "),
                    _ => None,
                };
                Some(Constraint {
                    name: Some(r.get(0)),
                    kind,
                    columns: if kind == ConstraintKind::Check {
                        Vec::new()
                    } else {
                        r.get(2)
                    },
                    references,
                    definition: definition.map(str::to_owned),
                })
            })
            .collect())
    }

    pub async fn indexes(&self, schema: &str, relation: &str) -> Result<Vec<Index>, DbError> {
        let rows = self
            .strings(
                "select ic.relname::text, \
                 array(select pg_catalog.pg_get_indexdef(i.indexrelid, k, true) \
                       from generate_series(1, i.indnkeyatts::int) k order by k), \
                 i.indisunique, i.indisprimary, \
                 exists (select 1 from pg_catalog.pg_constraint con \
                         where con.conindid = i.indexrelid and con.conrelid = c.oid), \
                 am.amname::text, pg_catalog.pg_get_expr(i.indpred, i.indrelid, true) \
                 from pg_catalog.pg_index i \
                 join pg_catalog.pg_class ic on ic.oid = i.indexrelid \
                 join pg_catalog.pg_class c on c.oid = i.indrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 join pg_catalog.pg_am am on am.oid = ic.relam \
                 where n.nspname = $1 and c.relname = $2 \
                 order by i.indisprimary desc, ic.relname",
                &[&schema, &relation],
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                // Null when the index was dropped while the query ran.
                let columns = r
                    .get::<_, Vec<Option<String>>>(1)
                    .into_iter()
                    .collect::<Option<_>>()?;
                let predicate: Option<String> = r.get(6);
                Some(Index {
                    name: r.get(0),
                    columns,
                    unique: r.get(2),
                    primary_key: r.get(3),
                    constraint: r.get(4),
                    method: Some(r.get(5)),
                    partial: predicate.is_some(),
                    predicate,
                })
            })
            .collect())
    }

    pub fn close(self) {
        drop(self.client);
        self.connection.abort();
        if let Some(exec) = self.exec.into_inner() {
            exec.close();
        }
    }
}

/// A trigger from its `pg_trigger.tgtype` bits.
fn trigger(name: String, tgtype: i32, enabled: bool) -> Trigger {
    const ROW: i32 = 1;
    const BEFORE: i32 = 1 << 1;
    const INSTEAD: i32 = 1 << 6;
    let timing = if tgtype & INSTEAD != 0 {
        "instead of"
    } else if tgtype & BEFORE != 0 {
        "before"
    } else {
        "after"
    };
    let events = [
        (1 << 2, "insert"),
        (1 << 4, "update"),
        (1 << 3, "delete"),
        (1 << 5, "truncate"),
    ];
    Trigger {
        name,
        timing: timing.to_owned(),
        events: super::trigger_events(
            events
                .iter()
                .filter(|(bit, _)| tgtype & bit != 0)
                .map(|(_, event)| *event),
        ),
        statement: tgtype & ROW == 0,
        enabled,
    }
}

/// A referential action from `pg_constraint` (`a` = no action, the default).
fn action(code: &str) -> Option<String> {
    let action = match code {
        "r" => "restrict",
        "c" => "cascade",
        "n" => "set null",
        "d" => "set default",
        _ => return None,
    };
    Some(action.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PasswordSource;

    #[test]
    fn decodes_trigger_types() {
        // after insert or update, for each row
        assert_eq!(
            trigger("t".into(), 1 | 4 | 16, true),
            Trigger {
                name: "t".into(),
                timing: "after".into(),
                events: vec!["insert".into(), "update".into()],
                statement: false,
                enabled: true,
            }
        );
        let before = trigger("b".into(), 2 | 8 | 32, false);
        assert_eq!(
            (
                before.timing.as_str(),
                before.events,
                before.statement,
                before.enabled
            ),
            (
                "before",
                vec!["delete".into(), "truncate".into()],
                true,
                false
            )
        );
        assert_eq!(trigger("i".into(), 1 | 64 | 4, true).timing, "instead of");
    }

    #[test]
    fn maps_referential_actions() {
        assert_eq!(action("a"), None);
        assert_eq!(action("r").as_deref(), Some("restrict"));
        assert_eq!(action("c").as_deref(), Some("cascade"));
        assert_eq!(action("n").as_deref(), Some("set null"));
        assert_eq!(action("d").as_deref(), Some("set default"));
    }

    #[test]
    fn config_carries_settings_and_password() {
        let config = PostgresConfig {
            host: "db".into(),
            port: 6543,
            database: "app".into(),
            user: "me".into(),
            ssl_mode: SslMode::Require,
            password: PasswordSource::Keyring,
            default_schema: None,
        };
        let pg = pg_config(&config, Some("pw"));
        assert_eq!(pg.get_ports(), [6543]);
        assert_eq!(pg.get_dbname(), Some("app"));
        assert_eq!(pg.get_user(), Some("me"));
        assert_eq!(pg.get_password(), Some(b"pw".as_slice()));
        assert_eq!(pg.get_ssl_mode(), tokio_postgres::config::SslMode::Require);
        assert_eq!(pg.get_application_name(), Some("querymoon"));
        assert_eq!(pg_config(&config, None).get_password(), None);
        for (mode, expected) in [
            (SslMode::Disable, tokio_postgres::config::SslMode::Disable),
            (SslMode::Prefer, tokio_postgres::config::SslMode::Prefer),
        ] {
            let c = PostgresConfig {
                ssl_mode: mode,
                ..config.clone()
            };
            assert_eq!(pg_config(&c, None).get_ssl_mode(), expected);
        }
    }

    #[tokio::test]
    async fn unreachable_server_gives_readable_error() {
        let config = PostgresConfig {
            host: "127.0.0.1".into(),
            port: 1, // Nothing listens on port 1.
            database: "d".into(),
            user: "u".into(),
            ssl_mode: SslMode::Disable,
            password: PasswordSource::None,
            default_schema: None,
        };
        let Err(err) = PgSession::connect(&config, &None.into(), Asking::User).await else {
            panic!("connecting to port 1 should fail");
        };
        assert!(
            err.message.to_lowercase().contains("connect")
                || err.message.to_lowercase().contains("refused"),
            "{err}"
        );
        assert!(!err.auth_failed);
    }

    /// A server that refuses every login with `code`, from `routine`.
    async fn refusing(code: &'static str, routine: Option<&'static str>) -> ConnectError {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = PostgresConfig {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            database: "d".into(),
            user: "u".into(),
            ssl_mode: SslMode::Disable,
            password: PasswordSource::None,
            default_schema: None,
        };
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let length = stream.read_u32().await.unwrap() as usize;
            let mut startup = vec![0; length - 4];
            stream.read_exact(&mut startup).await.unwrap();
            let mut fields = format!("SFATAL\0C{code}\0Mrefused\0");
            if let Some(routine) = routine {
                let _ = write!(fields, "R{routine}\0");
            }
            fields.push('\0');
            stream.write_u8(b'E').await.unwrap();
            let length = u32::try_from(fields.len() + 4).unwrap();
            stream.write_u32(length).await.unwrap();
            stream.write_all(fields.as_bytes()).await.unwrap();
        });
        PgSession::connect(&config, &None.into(), Asking::User)
            .await
            .err()
            .unwrap()
    }

    #[tokio::test]
    async fn rejected_logins_are_told_from_other_refusals() {
        for (code, routine, auth_failed, login_rejected) in [
            ("28P01", Some("auth_failed"), true, true),
            // PAM, LDAP and other external methods.
            ("28000", Some("auth_failed"), false, true),
            ("28000", None, false, true),
            // No pg_hba.conf entry, a role that may not log in.
            ("28000", Some("ClientAuthentication"), false, false),
            ("28000", Some("InitializeSessionUserId"), false, false),
            ("3D000", Some("InitPostgres"), false, false),
        ] {
            let err = refusing(code, routine).await;
            assert_eq!(err.message, "refused");
            assert_eq!(
                (err.auth_failed, err.login_rejected),
                (auth_failed, login_rejected),
                "{code} {routine:?}"
            );
        }
    }
}
