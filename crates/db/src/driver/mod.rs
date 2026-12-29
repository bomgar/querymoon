//! Database sessions behind one interface. Engines are variants of [`Session`]
//! (enum dispatch): adding an engine means adding a variant, and the compiler
//! points at everything that needs handling.

pub mod catalog;
mod credentials;
pub use credentials::{Asking, Credentials, TokenSource};
mod ddl;
pub use ddl::{DdlObject, ddl_text};
mod my_ddl;
mod my_exec;
mod mysql;
pub use mysql::use_sql;
mod pg_ddl;
mod pg_exec;
mod postgres;
pub use postgres::search_path_sql;
mod result;
mod sqlite;
mod sqlite_ddl;
pub use sqlite_ddl::CONSTRAINT_IN_TABLE;
mod sqlite_exec;
mod watch;

pub use result::{
    Cell, CellValues, ColumnKind, ColumnOrigin, ExecError, MAX_CELL_CHARS, MAX_MODIFYING_ROWS,
    MAX_PAGE_SIZE, Outcome, Page, Problem, ResultColumn, Severity, SourceColumn, command_of,
    page_size,
};

use crate::config::{MysqlConfig, PostgresConfig};
use crate::split::Dialect;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// Receives the severity and text of each client-facing database message.
/// An open result may keep delivering messages as more rows are read.
pub type MessageSink = Arc<dyn Fn(String, String) + Send + Sync>;

/// A database error, already phrased for users.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DbError(pub String);

/// Why opening a session failed, phrased for users. `auth_failed` tells a
/// rejected (or missing but required) password apart from other failures, so
/// the app can ask for another one. `login_rejected` is wider: also failures of
/// authentication outside the database (PAM, LDAP), where another token may
/// help but the server does not say that it was about the password.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ConnectError {
    pub message: String,
    pub auth_failed: bool,
    pub login_rejected: bool,
}

impl From<DbError> for ConnectError {
    fn from(err: DbError) -> Self {
        Self {
            message: err.0,
            auth_failed: false,
            login_rejected: false,
        }
    }
}

impl From<ConnectError> for DbError {
    fn from(err: ConnectError) -> Self {
        Self(err.message)
    }
}

/// Everything needed to open a session.
#[derive(Debug, Clone)]
pub enum ConnectTarget {
    Postgres {
        config: PostgresConfig,
        password: Credentials,
    },
    Mysql {
        config: MysqlConfig,
        password: Credentials,
    },
    Sqlite {
        path: PathBuf,
    },
}

/// Kind of a table-like object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum RelationKind {
    Table,
    View,
}

/// A table or view in a schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Relation {
    pub name: String,
    pub kind: RelationKind,
    /// Whether it can have indexes: tables (not foreign ones) and PostgreSQL
    /// materialized views (which are listed as views).
    pub indexable: bool,
    /// A PostgreSQL materialized view (its kind is [`RelationKind::View`]).
    pub materialized: bool,
}

/// Kind of a routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum RoutineKind {
    /// Functions, including PostgreSQL aggregates and window functions.
    Function,
    Procedure,
}

/// A function or procedure in a schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub name: String,
    /// Not `kind`: that is the tag of the tree node carrying it.
    #[serde(rename = "routineKind")]
    pub kind: RoutineKind,
    /// Argument list as the engine prints it, e.g. `a integer, b text`; it
    /// tells overloads (PostgreSQL) apart.
    pub arguments: String,
    /// Result type of a function; `None` for procedures.
    pub result: Option<String>,
}

/// A sequence in a schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Sequence {
    pub name: String,
    /// Its value type; `None` where the engine does not report one (MariaDB).
    pub data_type: Option<String>,
}

/// A trigger of a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Trigger {
    pub name: String,
    /// `before`, `after` or `instead of`.
    pub timing: String,
    /// `insert`, `update`, `delete`, `truncate`, in that order.
    pub events: Vec<String>,
    /// Fires once per statement rather than per row (PostgreSQL).
    pub statement: bool,
    /// `false` when it does not fire in ordinary sessions (PostgreSQL `ALTER
    /// TABLE ... DISABLE TRIGGER`, or enabled for replicas only).
    pub enabled: bool,
}

/// Trigger events in the order [`Trigger::events`] lists them.
const TRIGGER_EVENTS: [&str; 4] = ["insert", "update", "delete", "truncate"];

/// Sorts trigger events into their usual order, dropping duplicates.
pub(crate) fn trigger_events<'a>(events: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let events: Vec<String> = events.into_iter().map(str::to_ascii_lowercase).collect();
    TRIGGER_EVENTS
        .iter()
        .filter(|e| events.iter().any(|x| x == *e))
        .map(|e| (*e).to_owned())
        .collect()
}

/// A column of a table or view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    /// Part of a foreign key.
    pub foreign_key: bool,
}

/// An index of a table (or materialized view).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // One flag per marker shown in the tree.
pub struct Index {
    pub name: String,
    /// Key columns in index order; expressions as text (PostgreSQL) or
    /// `<expression>` (SQLite does not report them).
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary_key: bool,
    /// Created by a constraint (`UNIQUE`, `PRIMARY KEY`, `EXCLUDE`) rather than
    /// `CREATE INDEX`; SQLite's automatic indexes.
    pub constraint: bool,
    /// Access method (`btree`, `gin`, ...); `None` where there is no choice (SQLite).
    pub method: Option<String>,
    /// Partial index: it has a `WHERE` clause.
    pub partial: bool,
    /// The `WHERE` condition of a partial index, when the engine reports it.
    pub predicate: Option<String>,
}

/// Kind of a table constraint, in the order the tree lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ConstraintKind {
    PrimaryKey,
    ForeignKey,
    Unique,
    Check,
    /// PostgreSQL `EXCLUDE`.
    Exclusion,
}

/// A constraint of a table (NOT NULL is not one here: columns show it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Constraint {
    /// `None` where the engine does not report one (SQLite, except named checks).
    pub name: Option<String>,
    /// Not `kind`: that is the tag of the tree node carrying it.
    #[serde(rename = "constraintKind")]
    pub kind: ConstraintKind,
    /// Constrained columns in key order; empty for checks.
    pub columns: Vec<String>,
    /// What a foreign key references.
    pub references: Option<ForeignKeyTarget>,
    /// Check: the parenthesized condition; exclusion: `USING <method> (...)`.
    /// As the engine prints it.
    pub definition: Option<String>,
}

/// The referenced side of a foreign key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ForeignKeyTarget {
    /// `None` when it is the constrained table's own schema.
    pub schema: Option<String>,
    pub table: String,
    /// Referenced columns; empty when implicit (SQLite: the primary key).
    pub columns: Vec<String>,
    /// Referential actions in lower case; `None` for the default (no action).
    pub on_delete: Option<String>,
    pub on_update: Option<String>,
}

/// A referential action as shown: lower case, `None` for the default.
pub(crate) fn referential_action(action: &str) -> Option<String> {
    let action = action.trim().to_ascii_lowercase();
    (!action.is_empty() && action != "no action").then_some(action)
}

/// Whether a session's execution connection is inside a transaction, as the
/// database reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum TransactionState {
    /// No transaction: every statement commits on its own.
    #[default]
    Idle,
    /// A transaction is open; its changes wait for commit or rollback.
    Active,
    /// The transaction failed (PostgreSQL refuses every statement until it is
    /// rolled back); commit is not possible.
    Failed,
    /// The execution connection was lost while the transaction was open: the
    /// server rolled it back. Like a failed one, nothing runs until it is
    /// rolled back here too; commit is not possible.
    Lost,
}

/// Why a failed transaction cannot be committed.
pub const FAILED_TRANSACTION: &str =
    "The transaction failed; nothing can be committed. Roll it back.";

/// Why a lost transaction ([`TransactionState::Lost`]) cannot be committed,
/// and nothing runs until it is rolled back.
pub const LOST_TRANSACTION: &str = "The connection to the server was lost; the server rolled \
     back the open transaction. Roll it back to continue.";

/// Why a commit failed when the connection was lost while it was on its way:
/// the server may have committed before the connection went, or not.
pub const COMMIT_OUTCOME_UNKNOWN: &str = "The connection to the server was lost during the \
     commit; whether the transaction was committed is unknown. Check the data.";

/// An open connection to a database.
pub enum Session {
    Postgres(Box<postgres::PgSession>),
    Mysql(Box<mysql::MySession>),
    Sqlite(sqlite::SqliteSession),
}

impl Session {
    /// Opens a session.
    ///
    /// # Errors
    ///
    /// Connection or authentication failures, phrased for users.
    pub async fn connect(target: &ConnectTarget) -> Result<Self, ConnectError> {
        Self::connect_as(target, Asking::User).await
    }

    /// Opens a session, for background work without obtaining a token
    /// ([`TokenSource`]): no usable one is a rejected login.
    ///
    /// # Errors
    ///
    /// As [`connect`](Self::connect).
    pub async fn connect_as(target: &ConnectTarget, asking: Asking) -> Result<Self, ConnectError> {
        match target {
            ConnectTarget::Postgres { config, password } => {
                postgres::PgSession::connect(config, password, asking)
                    .await
                    .map(|s| Self::Postgres(Box::new(s)))
            }
            ConnectTarget::Mysql { config, password } => {
                mysql::MySession::connect(config, password, asking)
                    .await
                    .map(|s| Self::Mysql(Box::new(s)))
            }
            ConnectTarget::Sqlite { path } => sqlite::SqliteSession::open(path)
                .await
                .map(Self::Sqlite)
                .map_err(ConnectError::from),
        }
    }

    /// The server's version, e.g. `PostgreSQL 17.2` or `SQLite 3.47.0`.
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn server_version(&self) -> Result<String, DbError> {
        match self {
            Self::Postgres(s) => s.server_version().await,
            Self::Mysql(s) => Ok(s.server_version()),
            Self::Sqlite(s) => s.server_version().await,
        }
    }

    /// The databases of the server that accept connections, without templates,
    /// sorted by name. `None` for engines without databases on a server (SQLite).
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn databases(&self) -> Result<Option<Vec<String>>, DbError> {
        match self {
            Self::Postgres(s) => s.databases().await.map(Some),
            // The databases of a MySQL server are its schemas.
            Self::Mysql(_) | Self::Sqlite(_) => Ok(None),
        }
    }

    /// Schemas, without system schemas.
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn schemas(&self) -> Result<Vec<String>, DbError> {
        self.schemas_as(Asking::User).await
    }

    /// As [`schemas`](Self::schemas); `asking` says whether a lost connection may
    /// be opened again with a new token (MySQL).
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn schemas_as(&self, asking: Asking) -> Result<Vec<String>, DbError> {
        match self {
            Self::Postgres(s) => s.schemas().await,
            Self::Mysql(s) => s.schemas_as(asking).await,
            Self::Sqlite(s) => s.schemas().await,
        }
    }

    /// Tables and views of a schema, sorted by name.
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn relations(&self, schema: &str) -> Result<Vec<Relation>, DbError> {
        match self {
            Self::Postgres(s) => s.relations(schema).await,
            Self::Mysql(s) => s.relations(schema).await,
            Self::Sqlite(s) => s.relations(schema).await,
        }
    }

    /// Functions and procedures of a schema, by name, then arguments. Empty
    /// for engines without them (SQLite).
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn routines(&self, schema: &str) -> Result<Vec<Routine>, DbError> {
        match self {
            Self::Postgres(s) => s.routines(schema).await,
            Self::Mysql(s) => s.routines(schema).await,
            Self::Sqlite(_) => Ok(Vec::new()),
        }
    }

    /// Sequences of a schema, by name. Empty for engines without them (MySQL,
    /// SQLite).
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn sequences(&self, schema: &str) -> Result<Vec<Sequence>, DbError> {
        match self {
            Self::Postgres(s) => s.sequences(schema).await,
            Self::Mysql(s) => s.sequences(schema).await,
            Self::Sqlite(_) => Ok(Vec::new()),
        }
    }

    /// Triggers of a table, by name.
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn triggers(&self, schema: &str, relation: &str) -> Result<Vec<Trigger>, DbError> {
        let mut triggers = match self {
            Self::Postgres(s) => s.triggers(schema, relation).await,
            Self::Mysql(s) => s.triggers(schema, relation).await,
            Self::Sqlite(s) => s.triggers(schema, relation).await,
        }?;
        triggers.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(triggers)
    }

    /// Columns of a table or view, in table order.
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn columns(&self, schema: &str, relation: &str) -> Result<Vec<Column>, DbError> {
        match self {
            Self::Postgres(s) => s.columns(schema, relation).await,
            Self::Mysql(s) => s.columns(schema, relation).await,
            Self::Sqlite(s) => s.columns(schema, relation).await,
        }
    }

    /// Whether a SQLite table is `STRICT` (its `ANY` columns have no
    /// affinity); `false` for other engines.
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn strict(&self, schema: &str, relation: &str) -> Result<bool, DbError> {
        match self {
            Self::Postgres(_) | Self::Mysql(_) => Ok(false),
            Self::Sqlite(s) => s.strict(schema, relation).await,
        }
    }

    /// Indexes of a table or materialized view: the primary key first, then by
    /// name. Empty for relations without indexes (views).
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn indexes(&self, schema: &str, relation: &str) -> Result<Vec<Index>, DbError> {
        match self {
            Self::Postgres(s) => s.indexes(schema, relation).await,
            Self::Mysql(s) => s.indexes(schema, relation).await,
            Self::Sqlite(s) => s.indexes(schema, relation).await,
        }
    }

    /// Constraints of a table: by kind (primary key, foreign keys, unique,
    /// checks, exclusions), then by name.
    ///
    /// # Errors
    ///
    /// The query failed.
    pub async fn constraints(
        &self,
        schema: &str,
        relation: &str,
    ) -> Result<Vec<Constraint>, DbError> {
        let mut constraints = match self {
            Self::Postgres(s) => s.constraints(schema, relation).await,
            Self::Mysql(s) => s.constraints(schema, relation).await,
            Self::Sqlite(s) => s.constraints(schema, relation).await,
        }?;
        constraints.sort_by_key(|c| c.kind);
        Ok(constraints)
    }

    /// The DDL of an object, as statements (decision record 0040). On
    /// PostgreSQL this clears the session's `search_path`, so names come out
    /// qualified: call it on a session of its own
    /// (not the shared metadata session).
    ///
    /// # Errors
    ///
    /// The object is gone or has no DDL of its own, or a query failed.
    pub async fn ddl(&self, object: &DdlObject) -> Result<Vec<String>, DbError> {
        match self {
            Self::Postgres(s) => s.ddl(object).await,
            Self::Mysql(s) => s.ddl(object).await,
            Self::Sqlite(s) => s.ddl(object).await,
        }
    }

    /// The table columns that result columns come from, by name (on the
    /// metadata connection; PostgreSQL looks its oids up). `None` where a column
    /// has no origin or its table is gone.
    ///
    /// # Errors
    ///
    /// The lookup failed.
    pub async fn source_columns(
        &self,
        origins: &[Option<ColumnOrigin>],
    ) -> Result<Vec<Option<SourceColumn>>, DbError> {
        let named = |origin: &Option<ColumnOrigin>| match origin {
            Some(ColumnOrigin::Named {
                schema,
                table,
                column,
            }) => Some(SourceColumn {
                schema: schema.clone(),
                table: table.clone(),
                column: column.clone(),
            }),
            _ => None,
        };
        match self {
            Self::Postgres(s) => s.source_columns(origins).await,
            Self::Mysql(_) | Self::Sqlite(_) => Ok(origins.iter().map(named).collect()),
        }
    }

    /// The session's SQL dialect.
    #[must_use]
    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Postgres(_) => Dialect::Postgres,
            Self::Mysql(_) => Dialect::Mysql,
            Self::Sqlite(_) => Dialect::Sqlite,
        }
    }

    /// Executes one statement on the session's execution connection and returns its
    /// outcome; a result set comes with its first page of at most `page_size` rows
    /// (clamped to `1..=MAX_PAGE_SIZE`). Running a statement closes the previously
    /// open result. Statements autocommit unless a transaction is open (by the
    /// SQL itself or [`begin`](Self::begin)).
    ///
    /// Values are [`CellValues::Clipped`] (for the grid); see
    /// [`execute_with`](Self::execute_with).
    ///
    /// # Errors
    ///
    /// The statement failed; the error may point at a position in `sql`.
    pub async fn execute(&self, sql: &str, page_size: usize) -> Result<Outcome, ExecError> {
        self.execute_with(sql, page_size, CellValues::Clipped).await
    }

    /// Like [`execute`](Self::execute), with a choice of whether long values are
    /// cut; pages fetched from the result follow the same choice.
    ///
    /// A data-modifying statement (`INSERT ... RETURNING` and the like) is never
    /// left open: it runs to completion, at most [`MAX_MODIFYING_ROWS`] of its rows
    /// are kept and the rest are counted in [`Page::rows_dropped`].
    ///
    /// # Errors
    ///
    /// The statement failed; the error may point at a position in `sql`.
    pub async fn execute_with(
        &self,
        sql: &str,
        page_size: usize,
        values: CellValues,
    ) -> Result<Outcome, ExecError> {
        self.execute_reporting(sql, page_size, values, None).await
    }

    /// Like [`Self::execute_with`], forwarding messages as the driver receives them.
    ///
    /// # Errors
    ///
    /// The statement failed; the error may point at a position in `sql`.
    pub async fn execute_reporting(
        &self,
        sql: &str,
        page_size: usize,
        values: CellValues,
        messages: Option<MessageSink>,
    ) -> Result<Outcome, ExecError> {
        let page_size = result::page_size(page_size);
        match self {
            Self::Postgres(s) => s.execute(sql, page_size, values, messages).await,
            Self::Mysql(s) => s.execute(sql, page_size, values, messages).await,
            Self::Sqlite(s) => s.execute(sql, page_size, values).await,
        }
    }

    /// Which execution connection is open: changes whenever a new one is
    /// opened (e.g. after the old one was lost), so a transaction begun on one
    /// can tell it is gone. Constant for SQLite (its connection stays).
    #[must_use]
    pub fn exec_generation(&self) -> u64 {
        match self {
            Self::Postgres(s) => s.exec_generation(),
            Self::Mysql(s) => s.exec_generation(),
            Self::Sqlite(_) => 0,
        }
    }

    /// Runs an `UPDATE` on the execution connection (closing the open result)
    /// and returns how many rows it matched, also those it left unchanged (MySQL
    /// counts only changed rows as affected). Runs only on the connection of
    /// [`exec_generation`](Self::exec_generation) `generation`: never reconnects.
    ///
    /// # Errors
    ///
    /// The statement failed, the connection was lost or replaced, or it was no
    /// `UPDATE` (it returned rows).
    pub async fn execute_update(&self, sql: &str, generation: u64) -> Result<u64, ExecError> {
        match self {
            Self::Postgres(s) => s.update(sql, generation).await,
            Self::Mysql(s) => s.update(sql, generation).await,
            Self::Sqlite(_) => match self.execute(sql, 1).await? {
                Outcome::Done {
                    rows_affected: Some(n),
                    ..
                } => Ok(n),
                _ => Err(ExecError::new("not an UPDATE statement")),
            },
        }
    }

    /// Fetches the next page of the open result.
    ///
    /// # Errors
    ///
    /// No result is open (it was read to the end, or another statement ran), or
    /// reading failed.
    pub async fn fetch(&self, page_size: usize) -> Result<Page, DbError> {
        let page_size = result::page_size(page_size);
        match self {
            Self::Postgres(s) => s.fetch(page_size).await,
            Self::Mysql(s) => s.fetch(page_size).await,
            Self::Sqlite(s) => s.fetch(page_size).await,
        }
    }

    /// Checks a statement without running it: PostgreSQL parses and analyses it
    /// (prepare), SQLite compiles it. Runs on the metadata connection, so it does
    /// not wait for a running query. `Ok(None)` means no problem.
    ///
    /// # Errors
    ///
    /// The check itself could not be done (connection lost, database locked): that
    /// says nothing about the statement.
    pub async fn check(&self, sql: &str) -> Result<Option<Problem>, DbError> {
        match self {
            Self::Postgres(s) => s.check(sql).await,
            Self::Mysql(s) => s.check(sql).await,
            Self::Sqlite(s) => s.check(sql).await,
        }
    }

    /// The whole schema catalog: schemas, tables/views with columns, functions and
    /// the search path (on the metadata connection).
    ///
    /// # Errors
    ///
    /// A metadata query failed.
    pub async fn catalog(&self) -> Result<catalog::Catalog, DbError> {
        match self {
            Self::Postgres(s) => s.catalog().await,
            Self::Mysql(s) => s.catalog().await,
            Self::Sqlite(s) => s.catalog().await,
        }
    }

    /// Changes the default schema of an open session (PostgreSQL `search_path`;
    /// SQLite has no schemas in that sense, so nothing happens there).
    ///
    /// # Errors
    ///
    /// Setting it on the server failed.
    pub async fn set_default_schema(&self, schema: Option<String>) -> Result<(), DbError> {
        match self {
            Self::Postgres(s) => s.set_default_schema(schema).await,
            Self::Mysql(s) => s.set_default_schema(schema).await,
            Self::Sqlite(_) => Ok(()),
        }
    }

    /// Opens the execution connection now (it opens on first use otherwise), so a
    /// [`Canceller`] taken afterwards can reach every statement.
    ///
    /// # Errors
    ///
    /// Connecting failed.
    pub async fn prepare_execution(&self) -> Result<(), DbError> {
        match self {
            Self::Postgres(s) => s.prepare_execution().await,
            Self::Mysql(s) => s.prepare_execution().await,
            Self::Sqlite(s) => s.prepare_execution().await,
        }
    }

    /// Closes the open result without running anything: the database stops the
    /// query and frees what it holds (locks, snapshot). No-op if none is open.
    pub async fn close_result(&self) {
        match self {
            Self::Postgres(s) => s.close_result().await,
            Self::Mysql(s) => s.close_result().await,
            Self::Sqlite(s) => s.close_result().await,
        }
    }

    /// The transaction state of the execution connection, from the database
    /// (SQLite: not in autocommit mode; PostgreSQL: probed on the connection).
    /// Idle while the execution connection is not open.
    ///
    /// # Errors
    ///
    /// The database could not be asked. (A connection lost with a transaction
    /// is [`TransactionState::Lost`]; one lost without is idle.)
    pub async fn transaction_state(&self) -> Result<TransactionState, DbError> {
        match self {
            Self::Postgres(s) => s.transaction_state().await,
            Self::Mysql(s) => s.transaction_state().await,
            Self::Sqlite(s) => s.transaction_state().await,
        }
    }

    async fn transaction(&self, sql: &'static str) -> Result<(), DbError> {
        match self {
            Self::Postgres(s) => s.transaction(sql).await,
            Self::Mysql(s) => s.transaction(sql).await,
            Self::Sqlite(s) => s.transaction(sql).await,
        }
    }

    /// Opens a transaction on the execution connection (closes the open result).
    ///
    /// # Errors
    ///
    /// The database refused (e.g. a transaction is already open on SQLite).
    pub async fn begin(&self) -> Result<(), DbError> {
        self.transaction("begin").await
    }

    /// Commits the open transaction; nothing happens without one. Closes the
    /// open result.
    ///
    /// # Errors
    ///
    /// The transaction failed ([`FAILED_TRANSACTION`]), its connection was lost
    /// ([`LOST_TRANSACTION`]: the server rolled it back), it was lost while the
    /// commit was on its way ([`COMMIT_OUTCOME_UNKNOWN`]), or the commit failed
    /// (it then stays open on SQLite, e.g. while the database is locked).
    pub async fn commit(&self) -> Result<(), DbError> {
        match self.transaction_state().await? {
            TransactionState::Idle => Ok(()),
            TransactionState::Failed => Err(DbError(FAILED_TRANSACTION.into())),
            TransactionState::Lost => Err(DbError(LOST_TRANSACTION.into())),
            TransactionState::Active => self.transaction("commit").await,
        }
    }

    /// Rolls back the open, failed or lost transaction (a lost one was rolled
    /// back by the server: the session just goes on); nothing happens without
    /// one. Closes the open result.
    ///
    /// # Errors
    ///
    /// The rollback failed.
    pub async fn rollback(&self) -> Result<(), DbError> {
        match self.transaction_state().await? {
            TransactionState::Idle => Ok(()),
            TransactionState::Active | TransactionState::Failed | TransactionState::Lost => {
                self.transaction("rollback").await
            }
        }
    }

    /// A handle that cancels the statement running on this session. It does not
    /// borrow the session, so it can be used while a statement runs.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        match self {
            Self::Postgres(s) => Canceller::Postgres(s.cancel_slot()),
            Self::Mysql(s) => Canceller::Mysql(s.killer()),
            Self::Sqlite(s) => Canceller::Sqlite(s.interrupt_slot()),
        }
    }

    /// Closes the session.
    pub async fn close(self) {
        match self {
            Self::Postgres(s) => s.close(),
            Self::Mysql(s) => s.close(),
            Self::Sqlite(s) => s.close().await,
        }
    }
}

/// Cancels the statement running on a session (see [`Session::canceller`]).
#[derive(Clone)]
pub enum Canceller {
    Postgres(Arc<Mutex<Option<tokio_postgres::CancelToken>>>),
    Mysql(mysql::Killer),
    Sqlite(Arc<Mutex<Option<rusqlite::InterruptHandle>>>),
}

impl Canceller {
    /// Asks the database to stop the running statement. Does nothing when nothing
    /// was executed yet; an open result is closed. MySQL needs to log in for
    /// that: `false` when the server rejected the token (or none is known). Then
    /// [`renew_token`](Self::renew_token), and cancel again if it still runs.
    pub async fn cancel(&self) -> bool {
        match self {
            Self::Postgres(slot) => {
                let token = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(token) = token {
                    pg_exec::cancel(&token).await;
                }
            }
            Self::Mysql(killer) => return killer.kill(Asking::Never).await,
            Self::Sqlite(slot) => {
                if let Some(handle) = slot.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                    handle.interrupt();
                }
            }
        }
        true
    }

    /// Obtains a new token after a cancel was rejected.
    ///
    /// # Errors
    ///
    /// There is no token, phrased for users.
    pub async fn renew_token(&self) -> Result<(), DbError> {
        match self {
            Self::Mysql(killer) => killer.renew_token().await,
            Self::Postgres(_) | Self::Sqlite(_) => Ok(()),
        }
    }
}

/// Opens a session, reads the version and closes it again.
///
/// # Errors
///
/// Connection, authentication or query failures, phrased for users.
pub async fn test_connection(target: &ConnectTarget) -> Result<String, ConnectError> {
    let session = Session::connect(target).await?;
    let version = session.server_version().await;
    session.close().await;
    Ok(version?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PasswordSource, SslMode};

    #[test]
    fn debug_output_redacts_passwords() {
        let target = ConnectTarget::Postgres {
            config: PostgresConfig {
                host: "h".into(),
                port: 1,
                database: "d".into(),
                user: "u".into(),
                ssl_mode: SslMode::Disable,
                password: PasswordSource::Keyring,
                default_schema: None,
            },
            password: Some("s3cret".to_owned()).into(),
        };
        let debug = format!("{target:?}");
        assert!(!debug.contains("s3cret"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        let sqlite = ConnectTarget::Sqlite {
            path: "/x.db".into(),
        };
        assert!(format!("{sqlite:?}").contains("/x.db"));
    }

    #[test]
    fn metadata_serializes_camel_case() {
        let column = Column {
            name: "id".into(),
            data_type: "integer".into(),
            nullable: false,
            primary_key: true,
            foreign_key: false,
        };
        let json = serde_json::to_value(&column).unwrap();
        assert_eq!(json["dataType"], "integer");
        assert_eq!(json["primaryKey"], true);
        assert_eq!(json["foreignKey"], false);
        let relation = Relation {
            name: "v".into(),
            kind: RelationKind::View,
            indexable: true,
            materialized: false,
        };
        let json = serde_json::to_value(&relation).unwrap();
        assert_eq!(json["kind"], "view");
        assert_eq!(json["indexable"], true);
        let index = Index {
            name: "i".into(),
            columns: vec!["a".into()],
            unique: true,
            primary_key: false,
            constraint: false,
            method: None,
            partial: false,
            predicate: None,
        };
        assert_eq!(serde_json::to_value(&index).unwrap()["primaryKey"], false);
        let constraint = Constraint {
            name: None,
            kind: ConstraintKind::ForeignKey,
            columns: vec!["a".into()],
            references: Some(ForeignKeyTarget {
                schema: None,
                table: "t".into(),
                columns: vec![],
                on_delete: Some("cascade".into()),
                on_update: None,
            }),
            definition: None,
        };
        let json = serde_json::to_value(&constraint).unwrap();
        assert_eq!(json["constraintKind"], "foreignKey");
        assert_eq!(json["references"]["onDelete"], "cascade");
    }

    #[test]
    fn referential_actions_hide_the_default() {
        assert_eq!(referential_action("NO ACTION"), None);
        assert_eq!(referential_action(""), None);
        assert_eq!(referential_action("CASCADE"), Some("cascade".into()));
        assert_eq!(referential_action("SET NULL"), Some("set null".into()));
    }
}
