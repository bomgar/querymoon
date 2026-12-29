//! Executing SQL on PostgreSQL with paging.
//!
//! Statements run over the simple query protocol, so every value arrives as text
//! formatted by the server (as in `psql`). Column types come from preparing the
//! statement first. Paging relies on backpressure: `tokio-postgres` stops reading
//! the socket while a result's rows are not consumed, so an open result costs no
//! memory beyond the current page, but keeps its query running until it is read to
//! the end, cancelled, or replaced by the next statement.
//!
//! Inside a transaction block, a result left open is guarded by a savepoint:
//! closing it early cancels its query, which would fail the whole transaction;
//! rolling back to the savepoint undoes only the cancelled read.

use super::postgres::describe;
use super::result::{
    Cell, CellValues, ColumnKind, ColumnOrigin, ExecError, MAX_MODIFYING_ROWS, Outcome, Page,
    ResultColumn, command_of, counts_rows,
};
use super::{DbError, TransactionState};
use crate::split::{Dialect, copy_stream, modifies_data};
use futures_util::StreamExt;
use std::pin::Pin;
use tokio_postgres::error::{ErrorPosition, SqlState};
use tokio_postgres::types::{Kind, Type};
use tokio_postgres::{CancelToken, Client, SimpleQueryMessage, SimpleQueryRow, SimpleQueryStream};

/// How values of a PostgreSQL type are shown.
pub(super) fn kind_of(ty: &Type) -> ColumnKind {
    if let Kind::Domain(inner) = ty.kind() {
        return kind_of(inner);
    }
    match *ty {
        Type::BOOL => ColumnKind::Bool,
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID | Type::FLOAT4 | Type::FLOAT8 => {
            ColumnKind::Number
        }
        Type::NUMERIC | Type::MONEY => ColumnKind::Number,
        Type::JSON | Type::JSONB => ColumnKind::Json,
        Type::BYTEA => ColumnKind::Binary,
        Type::DATE
        | Type::TIME
        | Type::TIMETZ
        | Type::TIMESTAMP
        | Type::TIMESTAMPTZ
        | Type::INTERVAL => ColumnKind::Temporal,
        _ => ColumnKind::Text,
    }
}

/// The table column a prepared statement's column comes from (none for
/// expressions).
fn origin_of(column: &tokio_postgres::Column) -> Option<ColumnOrigin> {
    match (column.table_oid(), column.column_id()) {
        (Some(table), Some(column)) if table != 0 && column > 0 => {
            Some(ColumnOrigin::Oid { table, column })
        }
        _ => None,
    }
}

/// Phrases an execution error, with the position the server points at (converted
/// from its 1-based character index into a byte offset into `sql`).
pub(super) fn exec_error(err: &tokio_postgres::Error, sql: &str) -> ExecError {
    let position = err.as_db_error().and_then(|db| match db.position() {
        Some(ErrorPosition::Original(n)) => {
            let chars = usize::try_from(*n).ok()?.checked_sub(1)?;
            Some(sql.char_indices().nth(chars).map_or(sql.len(), |(i, _)| i))
        }
        _ => None,
    });
    ExecError {
        message: describe(err).0,
        position,
    }
}

/// Refuses `COPY ... FROM STDIN` / `COPY ... TO STDOUT` before it is sent: the
/// server would switch into the copy sub-protocol, which the simple query stream
/// cannot follow, breaking the connection and losing its transaction. Points at
/// the `STDIN` / `STDOUT` word.
pub(super) fn copy_refusal(sql: &str) -> Option<ExecError> {
    let stream = copy_stream(sql, Dialect::Postgres)?;
    let (direction, example) = if stream.from {
        ("FROM STDIN", "FROM '/path/on/server'")
    } else {
        ("TO STDOUT", "TO '/path/on/server'")
    };
    Some(ExecError {
        message: format!(
            "COPY ... {direction} is not supported: it needs the client-side copy protocol. \
             Use COPY ... {example} with a file on the database server instead"
        ),
        position: Some(stream.word.start),
    })
}

/// Asks the server to cancel whatever runs on the token's connection. Failing to
/// reach the server is logged; the caller then just waits for the query.
pub(super) async fn cancel(token: &CancelToken) {
    let result = match super::postgres::tls() {
        Ok(tls) => token.cancel_query(tls).await.map_err(|e| describe(&e)),
        Err(err) => Err(err),
    };
    if let Err(err) = result {
        tracing::warn!(sensitive = %err, "cancelling the query failed");
    }
}

/// A result whose rows have not all been read yet.
struct OpenResult {
    stream: Pin<Box<SimpleQueryStream>>,
    kinds: Vec<ColumnKind>,
    values: CellValues,
    /// A row read ahead to learn whether there are more.
    pending: Option<Vec<Cell>>,
}

/// Savepoint that guards an open result inside a transaction block.
const RESULT_SAVEPOINT: &str = "querymoon_open_result";

/// Asks whether the session is inside a transaction block. During the first
/// command of a transaction, `transaction_timestamp()` equals
/// `statement_timestamp()` (documented); a later command of an explicit block
/// sees an earlier transaction start. A failed block refuses every command with
/// `25P02`. (`tokio-postgres` does not expose the protocol's transaction status;
/// decision record 0027.)
const STATE_PROBE: &str = "select transaction_timestamp() <> statement_timestamp()";

/// The execution connection of a PostgreSQL session.
pub struct PgExec {
    client: Client,
    connection: tokio::task::JoinHandle<()>,
    messages: tokio::sync::watch::Sender<Option<super::MessageSink>>,
    open: Option<OpenResult>,
    /// The transaction state when the open result started: a query that only
    /// reads does not change it, and the probe cannot run while a result is open.
    open_state: TransactionState,
    /// The open result is guarded by [`RESULT_SAVEPOINT`].
    savepoint: bool,
}

fn cells(row: &SimpleQueryRow, kinds: &[ColumnKind], values: CellValues) -> Vec<Cell> {
    (0..row.len())
        .map(|i| {
            row.get(i).map(|value| match kinds.get(i) {
                Some(ColumnKind::Bool) => match value {
                    "t" => "true".to_owned(),
                    "f" => "false".to_owned(),
                    other => other.to_owned(),
                },
                _ => values.text(value.to_owned()),
            })
        })
        .collect()
}

impl PgExec {
    pub fn new(
        client: Client,
        connection: tokio::task::JoinHandle<()>,
        messages: tokio::sync::watch::Sender<Option<super::MessageSink>>,
    ) -> Self {
        Self {
            client,
            connection,
            messages,
            open: None,
            open_state: TransactionState::Idle,
            savepoint: false,
        }
    }

    /// The transaction state of the connection: probed on the server, or as it
    /// was when the open result started.
    pub async fn transaction_state(&mut self) -> Result<TransactionState, DbError> {
        if self.open.is_some() {
            return Ok(self.open_state);
        }
        self.probe().await
    }

    async fn probe(&self) -> Result<TransactionState, DbError> {
        match self.client.simple_query(STATE_PROBE).await {
            Ok(messages) => {
                let in_block = messages
                    .iter()
                    .any(|m| matches!(m, SimpleQueryMessage::Row(row) if row.get(0) == Some("t")));
                Ok(if in_block {
                    TransactionState::Active
                } else {
                    TransactionState::Idle
                })
            }
            Err(err) if err.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => {
                Ok(TransactionState::Failed)
            }
            Err(err) => Err(describe(&err)),
        }
    }

    /// Releases the savepoint of the open result that just ended; if its query
    /// was cancelled (the block failed), rolls back to it first.
    async fn end_savepoint(&mut self) {
        if !std::mem::take(&mut self.savepoint) {
            return;
        }
        let release = format!("release savepoint {RESULT_SAVEPOINT}");
        if self.client.batch_execute(&release).await.is_err() {
            let restore = format!("rollback to savepoint {RESULT_SAVEPOINT}; {release}");
            if let Err(err) = self.client.batch_execute(&restore).await {
                tracing::warn!(sensitive = %err, "restoring the transaction after closing a result failed");
            }
        }
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.client.cancel_token()
    }

    pub fn is_closed(&self) -> bool {
        self.client.is_closed()
    }

    /// Whether the connection is gone, after a command failed. Does not rely
    /// on timing: a server-side `FATAL` (e.g. `pg_terminate_backend`) reaches
    /// the failed command before the connection task sees the socket close,
    /// so an empty query is sent, which fails on a lost connection.
    pub async fn is_lost(&self) -> bool {
        self.open.is_none()
            && (self.client.is_closed() || self.client.simple_query("").await.is_err())
    }

    /// Ends the open result, if any: the server is asked to cancel the query and
    /// its remaining output is discarded, so the connection is free again.
    async fn close_open(&mut self) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        cancel(&self.client.cancel_token()).await;
        while open.stream.next().await.is_some() {}
        self.messages.send_replace(None);
        self.end_savepoint().await;
    }

    /// Executes one statement and returns its outcome with the first page.
    pub async fn execute(
        &mut self,
        sql: &str,
        page_size: usize,
        values: CellValues,
        messages: Option<super::MessageSink>,
    ) -> Result<Outcome, ExecError> {
        self.close_open().await;
        if let Some(refusal) = copy_refusal(sql) {
            return Err(refusal);
        }
        // Preparing gives the column types (the simple protocol only has names)
        // and reports syntax errors before anything runs.
        let (types, origins): (Vec<Type>, Vec<Option<ColumnOrigin>>) =
            match self.client.prepare(sql).await {
                Ok(statement) => statement
                    .columns()
                    .iter()
                    .map(|c| (c.type_().clone(), origin_of(c)))
                    .unzip(),
                Err(err) => return Err(exec_error(&err, sql)),
            };
        let modifies = modifies_data(sql, Dialect::Postgres);
        // A result that may stay open inside a transaction block gets a savepoint,
        // so closing it early does not fail the transaction.
        let guarded = if types.is_empty() || modifies {
            false
        } else {
            self.open_state = self.probe().await.map_err(ExecError::from)?;
            if self.open_state == TransactionState::Active {
                self.client
                    .batch_execute(&format!("savepoint {RESULT_SAVEPOINT}"))
                    .await
                    .map_err(|e| exec_error(&e, sql))?;
            }
            self.open_state == TransactionState::Active
        };
        // The socket task receives notices independently of result rows.
        // Leave the sink installed until this stream is fully drained.
        self.messages.send_replace(messages);
        let result = self
            .run(sql, &types, &origins, page_size, values, modifies)
            .await;
        // A statement that failed fails the transaction block, as in psql; one
        // that ended releases its savepoint at once.
        self.savepoint = guarded && result.is_ok();
        if self.open.is_none() {
            self.messages.send_replace(None);
            self.end_savepoint().await;
        }
        result
    }

    /// Runs a prepared statement over the simple protocol.
    async fn run(
        &mut self,
        sql: &str,
        types: &[Type],
        origins: &[Option<ColumnOrigin>],
        page_size: usize,
        values: CellValues,
        modifies: bool,
    ) -> Result<Outcome, ExecError> {
        let stream = self
            .client
            .simple_query_raw(sql)
            .await
            .map_err(|e| exec_error(&e, sql))?;
        let mut stream = Box::pin(stream);
        loop {
            match stream.next().await {
                Some(Ok(SimpleQueryMessage::RowDescription(description))) => {
                    let described: Vec<ResultColumn> = description
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let ty = types.get(i);
                            ResultColumn {
                                name: c.name().to_owned(),
                                data_type: ty.map_or_else(String::new, |t| t.name().to_owned()),
                                kind: ty.map_or(ColumnKind::Text, kind_of),
                                origin: origins.get(i).cloned().flatten(),
                            }
                        })
                        .collect();
                    let mut open = OpenResult {
                        stream,
                        kinds: described.iter().map(|c| c.kind).collect(),
                        values,
                        pending: None,
                    };
                    // A data-modifying statement is not left open: until it ends,
                    // autocommit would not commit it and its locks would stay held.
                    let page = if modifies {
                        Self::read_to_end(&mut open, sql).await?
                    } else {
                        Self::read_page(&mut open, page_size)
                            .await
                            .map_err(|e| ExecError::new(e.0))?
                    };
                    if page.more {
                        self.open = Some(open);
                    }
                    return Ok(Outcome::Rows {
                        columns: described,
                        page,
                    });
                }
                Some(Ok(SimpleQueryMessage::CommandComplete(n))) => {
                    let command = command_of(sql);
                    let rows_affected = counts_rows(&command).then_some(n);
                    // Drain whatever follows (nothing for a single statement).
                    while stream.next().await.is_some() {}
                    return Ok(Outcome::Done {
                        command,
                        rows_affected,
                    });
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(exec_error(&err, sql)),
                None => {
                    return Ok(Outcome::Done {
                        command: command_of(sql),
                        rows_affected: None,
                    });
                }
            }
        }
    }

    /// Reads up to `page_size` rows, plus one ahead to know whether there are more.
    async fn read_page(open: &mut OpenResult, page_size: usize) -> Result<Page, DbError> {
        let mut rows = Vec::with_capacity(page_size.min(1024));
        rows.extend(open.pending.take());
        loop {
            match open.stream.next().await {
                Some(Ok(SimpleQueryMessage::Row(row))) => {
                    let cells = cells(&row, &open.kinds, open.values);
                    if rows.len() == page_size {
                        open.pending = Some(cells);
                        return Ok(Page::new(rows, true));
                    }
                    rows.push(cells);
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(describe(&err)),
                None => return Ok(Page::new(rows, false)),
            }
        }
    }

    /// Runs the statement to completion: keeps up to [`MAX_MODIFYING_ROWS`] rows
    /// and counts the rest as dropped.
    async fn read_to_end(open: &mut OpenResult, sql: &str) -> Result<Page, ExecError> {
        let mut page = Self::read_page(open, MAX_MODIFYING_ROWS)
            .await
            .map_err(|e| ExecError::new(e.0))?;
        if !page.more {
            return Ok(page);
        }
        let mut dropped = u64::from(open.pending.take().is_some());
        while let Some(message) = open.stream.next().await {
            match message {
                Ok(SimpleQueryMessage::Row(_)) => dropped += 1,
                Ok(_) => {}
                Err(err) => return Err(exec_error(&err, sql)),
            }
        }
        page.more = false;
        page.rows_dropped = Some(dropped);
        Ok(page)
    }

    /// Fetches the next page of the open result.
    pub async fn fetch(&mut self, page_size: usize) -> Result<Page, DbError> {
        let Some(mut open) = self.open.take() else {
            return Err(DbError(
                "this result is closed; run the statement again to see more rows".into(),
            ));
        };
        let page = Self::read_page(&mut open, page_size).await;
        if !page.as_ref().is_ok_and(|p| p.more) {
            self.messages.send_replace(None);
        }
        match &page {
            Ok(p) if p.more => self.open = Some(open),
            Ok(_) => self.end_savepoint().await,
            // A real error fails the transaction block, as it would in psql.
            Err(_) => self.savepoint = false,
        }
        page
    }

    /// Runs a statement without a result (e.g. `SET`), closing the open result.
    pub async fn batch(&mut self, sql: &str) -> Result<(), DbError> {
        self.close_open().await;
        self.client
            .batch_execute(sql)
            .await
            .map_err(|e| describe(&e))
    }

    /// Closes the open result, if any.
    pub async fn close_result(&mut self) {
        self.close_open().await;
    }

    pub fn close(self) {
        drop(self.client);
        self.connection.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_copy_with_the_client_stream() {
        let sql = "copy t from stdin with csv";
        let err = copy_refusal(sql).unwrap();
        assert!(err.message.contains("FROM STDIN is not supported"), "{err}");
        assert!(err.message.contains("FROM '/path/on/server'"), "{err}");
        assert_eq!(err.position, sql.find("stdin"));
        let err = copy_refusal("COPY (select 1) TO STDOUT").unwrap();
        assert!(err.message.contains("TO STDOUT is not supported"), "{err}");
        assert!(err.message.contains("TO '/path/on/server'"), "{err}");
        // The keyword decides the direction, not the stream word.
        let sql = "copy (select 1) to stdin";
        let err = copy_refusal(sql).unwrap();
        assert!(err.message.contains("TO STDOUT is not supported"), "{err}");
        assert_eq!(err.position, sql.find("stdin"));
        let err = copy_refusal("copy t from stdout").unwrap();
        assert!(err.message.contains("FROM STDIN is not supported"), "{err}");
        assert!(copy_refusal("copy t from '/tmp/t.csv'").is_none());
        assert!(copy_refusal("select 1").is_none());
    }

    #[test]
    fn kinds_of_types() {
        assert_eq!(kind_of(&Type::BOOL), ColumnKind::Bool);
        assert_eq!(kind_of(&Type::INT8), ColumnKind::Number);
        assert_eq!(kind_of(&Type::NUMERIC), ColumnKind::Number);
        assert_eq!(kind_of(&Type::JSONB), ColumnKind::Json);
        assert_eq!(kind_of(&Type::BYTEA), ColumnKind::Binary);
        assert_eq!(kind_of(&Type::TIMESTAMPTZ), ColumnKind::Temporal);
        assert_eq!(kind_of(&Type::TEXT), ColumnKind::Text);
        assert_eq!(kind_of(&Type::INT4_ARRAY), ColumnKind::Text);
        let domain = Type::new(
            "positive".into(),
            0,
            Kind::Domain(Type::INT4),
            "public".into(),
        );
        assert_eq!(kind_of(&domain), ColumnKind::Number);
    }
}
