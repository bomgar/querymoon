//! Executing SQL on MySQL / MariaDB with paging.
//!
//! Statements run over the text protocol, so every value arrives as text
//! formatted by the server (as in the `mysql` client). An open result borrows
//! its connection in `mysql_async`, so the execution connection lives in a task
//! of its own that takes commands over a channel: while a result is open, the
//! task waits for the next command with the result in hand. Paging relies on
//! backpressure: rows are read from the socket one page at a time, so an open
//! result costs no memory beyond the current page but keeps its query running
//! until it is read to the end or killed.
//!
//! Closing a result early kills its query (`KILL QUERY` from a separate
//! connection) and discards what was already sent. Unlike PostgreSQL, a killed
//! statement does not fail the transaction, so no savepoint is needed.

use super::mysql::{Killer, describe, exec_error, is_lost};
use super::result::{
    Cell, CellValues, ColumnKind, ColumnOrigin, ExecError, MAX_MODIFYING_ROWS, Outcome, Page,
    ResultColumn, command_of, counts_rows,
};
use super::{Asking, DbError, TransactionState};
use crate::split::{Dialect, modifies_data};
use mysql_async::consts::{ColumnFlags, ColumnType, StatusFlags};
use mysql_async::prelude::Queryable;
use mysql_async::{Column, Conn, QueryResult, TextProtocol, Value};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// The character set number of binary strings.
const BINARY_CHARSET: u16 = 63;

/// A connection unused for longer than this is pinged before the next command:
/// the server may have closed it meanwhile (`wait_timeout`).
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// The type name and display kind of a result column.
pub(super) fn describe_column(column: &Column) -> (String, ColumnKind) {
    let flags = column.flags();
    let binary = column.character_set() == BINARY_CHARSET;
    let unsigned = flags.contains(ColumnFlags::UNSIGNED_FLAG);
    let number = |name: &str| {
        let name = if unsigned {
            format!("{name} unsigned")
        } else {
            name.to_owned()
        };
        (name, ColumnKind::Number)
    };
    let text = |name: &str, binary_name: &str| {
        if binary {
            (binary_name.to_owned(), ColumnKind::Binary)
        } else {
            (name.to_owned(), ColumnKind::Text)
        }
    };
    match column.column_type() {
        ColumnType::MYSQL_TYPE_TINY => number("tinyint"),
        ColumnType::MYSQL_TYPE_SHORT => number("smallint"),
        ColumnType::MYSQL_TYPE_INT24 => number("mediumint"),
        ColumnType::MYSQL_TYPE_LONG => number("int"),
        ColumnType::MYSQL_TYPE_LONGLONG => number("bigint"),
        ColumnType::MYSQL_TYPE_FLOAT => number("float"),
        ColumnType::MYSQL_TYPE_DOUBLE => number("double"),
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => number("decimal"),
        ColumnType::MYSQL_TYPE_YEAR => ("year".into(), ColumnKind::Number),
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => {
            ("date".into(), ColumnKind::Temporal)
        }
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => {
            ("time".into(), ColumnKind::Temporal)
        }
        ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_DATETIME2 => {
            ("datetime".into(), ColumnKind::Temporal)
        }
        ColumnType::MYSQL_TYPE_TIMESTAMP | ColumnType::MYSQL_TYPE_TIMESTAMP2 => {
            ("timestamp".into(), ColumnKind::Temporal)
        }
        ColumnType::MYSQL_TYPE_JSON => ("json".into(), ColumnKind::Json),
        ColumnType::MYSQL_TYPE_BIT => ("bit".into(), ColumnKind::Binary),
        ColumnType::MYSQL_TYPE_GEOMETRY => ("geometry".into(), ColumnKind::Binary),
        ColumnType::MYSQL_TYPE_NULL => ("null".into(), ColumnKind::Text),
        ColumnType::MYSQL_TYPE_STRING if flags.contains(ColumnFlags::ENUM_FLAG) => {
            ("enum".into(), ColumnKind::Text)
        }
        ColumnType::MYSQL_TYPE_STRING if flags.contains(ColumnFlags::SET_FLAG) => {
            ("set".into(), ColumnKind::Text)
        }
        ColumnType::MYSQL_TYPE_STRING => text("char", "binary"),
        ColumnType::MYSQL_TYPE_VARCHAR | ColumnType::MYSQL_TYPE_VAR_STRING => {
            text("varchar", "varbinary")
        }
        ColumnType::MYSQL_TYPE_TINY_BLOB
        | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
        | ColumnType::MYSQL_TYPE_LONG_BLOB
        | ColumnType::MYSQL_TYPE_BLOB => text("text", "blob"),
        _ => text("", ""),
    }
}

/// A value as shown: text as the server sent it, binary values in hex.
pub(super) fn cell(value: Value, kind: ColumnKind, values: CellValues) -> Cell {
    match value {
        Value::NULL => None,
        Value::Bytes(bytes) if kind == ColumnKind::Binary => Some(values.hex(&bytes)),
        Value::Bytes(bytes) => Some(values.text(String::from_utf8_lossy(&bytes).into_owned())),
        other => Some(values.text(other.as_sql(true))),
    }
}

/// The transaction state the server reported in its last OK packet.
fn state_of(conn: &Conn) -> Option<TransactionState> {
    conn.last_ok_packet().map(|ok| {
        if ok
            .status_flags()
            .contains(StatusFlags::SERVER_STATUS_IN_TRANS)
        {
            TransactionState::Active
        } else {
            TransactionState::Idle
        }
    })
}

/// Asks the server for the transaction state: `DO 0` touches nothing, and its
/// OK packet carries the status flags (`SERVER_STATUS_IN_TRANS`).
async fn probe(conn: &mut Conn) -> Result<TransactionState, DbError> {
    conn.query_drop("do 0").await.map_err(|e| describe(&e))?;
    Ok(state_of(conn).unwrap_or_default())
}

enum Command {
    Execute {
        sql: String,
        page_size: usize,
        values: CellValues,
        messages: Option<super::MessageSink>,
        reply: oneshot::Sender<Result<(Outcome, TransactionState), ExecError>>,
    },
    Fetch {
        page_size: usize,
        reply: oneshot::Sender<Result<Page, DbError>>,
    },
    Batch {
        sql: String,
        reply: oneshot::Sender<Result<(), DbError>>,
    },
    /// Runs an `UPDATE` and answers with the rows it matched.
    Update {
        sql: String,
        reply: oneshot::Sender<Result<u64, ExecError>>,
    },
    State {
        reply: oneshot::Sender<Result<TransactionState, DbError>>,
    },
    CloseResult {
        reply: oneshot::Sender<()>,
    },
    /// Checks a connection that was idle for a while; the task ends if it is lost.
    Check {
        reply: oneshot::Sender<()>,
    },
}

/// The execution connection of a MySQL session: a handle to its task.
pub struct MyExec {
    commands: mpsc::UnboundedSender<Command>,
    task: tokio::task::JoinHandle<()>,
}

fn gone() -> DbError {
    DbError("the connection to the server was lost".into())
}

impl MyExec {
    /// Starts the task that owns `conn`; `killer` kills its queries.
    pub fn start(conn: Conn, killer: Killer) -> Self {
        let (commands, receiver) = mpsc::unbounded_channel();
        let task = tokio::spawn(
            Worker {
                conn,
                commands: receiver,
                killer,
                used: Instant::now(),
            }
            .serve(),
        );
        Self { commands, task }
    }

    /// Whether the connection is gone (lost, or its task ended).
    pub fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).ok()?;
        answer.await.ok()
    }

    /// Makes sure a connection that was idle for a while still works.
    pub async fn check(&self) {
        self.ask(|reply| Command::Check { reply }).await;
    }

    /// Whether the connection is gone, after a command failed: waits until the
    /// task has handled the failure (it ends when the connection was lost).
    pub async fn is_lost(&self) -> bool {
        self.check().await;
        self.is_closed()
    }

    /// Executes one statement: its outcome, and the transaction state after
    /// it, from the status flags of the server's last OK packet (no extra
    /// round trip). While its result stays open: the state before it (a read
    /// does not change it, and the connection cannot be asked meanwhile).
    pub async fn execute(
        &self,
        sql: &str,
        page_size: usize,
        values: CellValues,
        messages: Option<super::MessageSink>,
    ) -> Result<(Outcome, TransactionState), ExecError> {
        let sql = sql.to_owned();
        self.ask(|reply| Command::Execute {
            sql,
            page_size,
            values,
            messages,
            reply,
        })
        .await
        .unwrap_or_else(|| Err(gone().into()))
    }

    pub async fn fetch(&self, page_size: usize) -> Result<Page, DbError> {
        self.ask(|reply| Command::Fetch { page_size, reply })
            .await
            .unwrap_or_else(|| Err(gone()))
    }

    /// Runs a statement without a result (e.g. `commit`), closing the open result.
    pub async fn batch(&self, sql: &str) -> Result<(), DbError> {
        let sql = sql.to_owned();
        self.ask(|reply| Command::Batch { sql, reply })
            .await
            .unwrap_or_else(|| Err(gone()))
    }

    /// Runs an `UPDATE` (closing the open result) and returns the rows it
    /// matched: also those whose values did not change, which MySQL's affected
    /// rows leave out.
    pub async fn update(&self, sql: &str) -> Result<u64, ExecError> {
        let sql = sql.to_owned();
        self.ask(|reply| Command::Update { sql, reply })
            .await
            .unwrap_or_else(|| Err(gone().into()))
    }

    /// The transaction state: asked on the server, or as it was when the open
    /// result started (the connection is busy with it).
    pub async fn transaction_state(&self) -> Result<TransactionState, DbError> {
        self.ask(|reply| Command::State { reply })
            .await
            .unwrap_or_else(|| Err(gone()))
    }

    pub async fn close_result(&self) {
        self.ask(|reply| Command::CloseResult { reply }).await;
    }

    /// Ends the task; the connection closes (an open transaction rolls back).
    pub fn close(self) {
        drop(self.commands);
        // The task disconnects once it sees the channel closed; it is not
        // aborted, so an open result is killed and the server told goodbye.
        drop(self.task);
    }
}

/// The task owning the execution connection.
struct Worker {
    conn: Conn,
    commands: mpsc::UnboundedReceiver<Command>,
    killer: Killer,
    used: Instant,
}

/// A result whose rows have not all been read yet.
struct Reading {
    kinds: Vec<ColumnKind>,
    values: CellValues,
    /// A row read ahead to learn whether there are more.
    pending: Option<Vec<Cell>>,
}

impl Reading {
    /// Reads up to `page_size` rows, plus one ahead to know whether there are more.
    async fn page(
        &mut self,
        result: &mut QueryResult<'_, 'static, TextProtocol>,
        page_size: usize,
    ) -> Result<Page, mysql_async::Error> {
        let mut rows = Vec::with_capacity(page_size.min(1024));
        rows.extend(self.pending.take());
        while let Some(row) = result.next().await? {
            let cells: Vec<Cell> = row
                .unwrap()
                .into_iter()
                .enumerate()
                .map(|(i, value)| {
                    let kind = self.kinds.get(i).copied().unwrap_or(ColumnKind::Text);
                    cell(value, kind, self.values)
                })
                .collect();
            if rows.len() == page_size {
                self.pending = Some(cells);
                return Ok(Page::new(rows, true));
            }
            rows.push(cells);
        }
        Ok(Page::new(rows, false))
    }

    /// Reads to the end: keeps up to [`MAX_MODIFYING_ROWS`] rows and counts the
    /// rest as dropped.
    async fn read_to_end(
        &mut self,
        result: &mut QueryResult<'_, 'static, TextProtocol>,
    ) -> Result<Page, mysql_async::Error> {
        let mut page = self.page(result, MAX_MODIFYING_ROWS).await?;
        if !page.more {
            return Ok(page);
        }
        let mut dropped = u64::from(self.pending.take().is_some());
        while result.next().await?.is_some() {
            dropped += 1;
        }
        page.more = false;
        page.rows_dropped = Some(dropped);
        Ok(page)
    }
}

/// The columns of the first result set that has any, skipping sets without
/// (a `CALL` may start with them); `None` when the statement returned no rows.
async fn first_columns(
    result: &mut QueryResult<'_, 'static, TextProtocol>,
) -> Result<Option<Vec<ResultColumn>>, mysql_async::Error> {
    loop {
        if let Some(columns) = result.columns().filter(|c| !c.is_empty()) {
            return Ok(Some(
                columns
                    .iter()
                    .map(|c| {
                        let (data_type, kind) = describe_column(c);
                        ResultColumn {
                            name: c.name_str().into_owned(),
                            data_type,
                            kind,
                            origin: origin_of(c),
                        }
                    })
                    .collect(),
            ));
        }
        if result.is_empty() {
            return Ok(None);
        }
        result.next().await?;
    }
}

/// The table column a result column comes from (none for expressions).
fn origin_of(column: &Column) -> Option<ColumnOrigin> {
    let table = column.org_table_str();
    let name = column.org_name_str();
    let schema = column.schema_str();
    if table.is_empty() || name.is_empty() || schema.is_empty() {
        return None;
    }
    Some(ColumnOrigin::Named {
        schema: schema.into_owned(),
        table: table.into_owned(),
        column: name.into_owned(),
    })
}

/// The rows an `UPDATE` matched, from the server's info (`Rows matched: 1
/// Changed: 0  Warnings: 0`); `affected` when it says nothing about them.
fn matched_rows(info: &str, affected: u64) -> u64 {
    info.split("Rows matched:")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(affected)
}

async fn update(conn: &mut Conn, sql: &str) -> Result<u64, ExecError> {
    let result = conn
        .query_iter(sql)
        .await
        .map_err(|e| exec_error(&e, sql))?;
    let matched = matched_rows(&result.info(), result.affected_rows());
    result
        .drop_result()
        .await
        .map_err(|e| exec_error(&e, sql))?;
    Ok(matched)
}

/// Reads what is left of a result (further result sets of a `CALL` included).
async fn finish(result: QueryResult<'_, 'static, TextProtocol>) {
    if let Err(err) = result.drop_result().await {
        tracing::debug!("discarding the rest of a result: {err}");
    }
}

// Diagnostics belong to the last statement on this connection. Collect them
// before replying, while the next statement (or state probe) is still queued.
async fn report_messages(
    conn: &mut Conn,
    messages: Option<super::MessageSink>,
    failure: Option<&mysql_async::Error>,
) {
    // ERR clears the last OK packet, including its warning count. The server
    // can still have diagnostics from before the error.
    let terminal = match failure {
        Some(mysql_async::Error::Server(err)) => Some(err.code),
        Some(_) => return,
        None => None,
    };
    let Some(send) = messages else { return };
    if !conn.info().is_empty() {
        send("Info".into(), conn.info().into_owned());
    }
    if terminal.is_some() || conn.get_warnings() > 0 {
        let Ok(rows) = conn.query::<mysql_async::Row, _>("SHOW WARNINGS").await else {
            tracing::debug!("could not read database warnings");
            return;
        };
        for row in rows {
            if let (Some(Value::Bytes(level)), Some(Value::Bytes(text))) =
                (row.as_ref(0), row.as_ref(2))
            {
                // The statement or fetch already shows this error.
                if level == b"Error"
                    && terminal.is_some_and(|code| {
                        row.get_opt::<u16, _>(1).and_then(Result::ok) == Some(code)
                    })
                {
                    continue;
                }
                send(
                    String::from_utf8_lossy(level).into_owned(),
                    String::from_utf8_lossy(text).into_owned(),
                );
            }
        }
    }
}

async fn stop_result(
    result: QueryResult<'_, 'static, TextProtocol>,
    killer: &Killer,
    other: Option<&Command>,
) {
    // Anything else needs the connection: stop the query first.
    // Closing a result may be background work (an idle one).
    let asking = match other {
        None | Some(Command::CloseResult { .. }) => Asking::Never,
        Some(_) => Asking::User,
    };
    killer.kill(asking).await;
    if let Err(err) = result.drop_result().await
        && is_lost(&err)
    {
        tracing::debug!("closing a result lost the connection: {err}");
    }
}

fn closed_result() -> DbError {
    DbError("this result is closed; run the statement again to see more rows".into())
}

impl Worker {
    async fn open_state(&mut self) -> Result<TransactionState, DbError> {
        match state_of(&self.conn) {
            Some(state) => Ok(state),
            None => probe(&mut self.conn).await,
        }
    }

    async fn serve(mut self) {
        let mut next: Option<Command> = None;
        loop {
            let command = match next.take() {
                Some(command) => command,
                None => match self.commands.recv().await {
                    Some(command) => command,
                    None => break,
                },
            };
            let idle = self.used.elapsed() > IDLE_CHECK;
            self.used = Instant::now();
            match command {
                Command::Execute {
                    sql,
                    page_size,
                    values,
                    messages,
                    reply,
                } => next = self.execute(&sql, page_size, values, messages, reply).await,
                Command::Fetch { reply, .. } => {
                    let _ = reply.send(Err(closed_result()));
                }
                Command::Batch { sql, reply } => {
                    let result = self.conn.query_drop(sql).await.map_err(|e| describe(&e));
                    let _ = reply.send(result);
                }
                Command::Update { sql, reply } => {
                    let _ = reply.send(update(&mut self.conn, &sql).await);
                }
                Command::State { reply } => {
                    let _ = reply.send(probe(&mut self.conn).await);
                }
                Command::CloseResult { reply } => {
                    let _ = reply.send(());
                }
                Command::Check { reply } => {
                    if idle && let Err(err) = self.conn.ping().await {
                        tracing::debug!("execution connection lost: {err}");
                        let _ = reply.send(());
                        return;
                    }
                    let _ = reply.send(());
                }
            }
            if self.conn.is_disconnected() {
                return;
            }
        }
        if let Err(err) = self.conn.disconnect().await {
            tracing::debug!("closing the execution connection: {err}");
        }
    }

    /// Executes one statement and answers with its outcome and first page. A
    /// result that stays open is served here until a command other than a
    /// fetch or a state question arrives: that command is returned to be run
    /// next, after the result was closed.
    async fn execute(
        &mut self,
        sql: &str,
        page_size: usize,
        values: CellValues,
        messages: Option<super::MessageSink>,
        reply: oneshot::Sender<Result<(Outcome, TransactionState), ExecError>>,
    ) -> Option<Command> {
        let modifies = modifies_data(sql, Dialect::Mysql);
        // The state while a result is open: as before the statement (a read
        // does not change it, and the connection cannot be asked meanwhile).
        let open_state = match self.open_state().await {
            Ok(state) => state,
            Err(err) => {
                let _ = reply.send(Err(err.into()));
                return None;
            }
        };
        let Self {
            conn,
            commands,
            killer,
            ..
        } = self;
        let mut result = match conn.query_iter(sql).await {
            Ok(result) => result,
            Err(err) => {
                report_messages(conn, messages, Some(&err)).await;
                let _ = reply.send(Err(exec_error(&err, sql)));
                return None;
            }
        };
        let described = match first_columns(&mut result).await {
            Ok(Some(columns)) => columns,
            Ok(None) => {
                let command = command_of(sql);
                let rows_affected = counts_rows(&command).then(|| result.affected_rows());
                finish(result).await;
                report_messages(conn, messages, None).await;
                let done = Outcome::Done {
                    command,
                    rows_affected,
                };
                let _ = reply.send(Ok((done, state_of(conn).unwrap_or(open_state))));
                return None;
            }
            Err(err) => {
                finish(result).await;
                report_messages(conn, messages, Some(&err)).await;
                let _ = reply.send(Err(exec_error(&err, sql)));
                return None;
            }
        };
        let mut reading = Reading {
            kinds: described.iter().map(|c| c.kind).collect(),
            values,
            pending: None,
        };
        // A data-modifying statement (MariaDB's `RETURNING`) is not left open.
        let page = if modifies {
            reading.read_to_end(&mut result).await
        } else {
            reading.page(&mut result, page_size).await
        };
        let map_err = |e| exec_error(&e, sql);
        let rows = |page| Outcome::Rows {
            columns: described,
            page,
        };
        if !page.as_ref().is_ok_and(|p| p.more) {
            finish(result).await;
            report_messages(conn, messages, page.as_ref().err()).await;
            let state = state_of(conn).unwrap_or(open_state);
            let _ = reply.send(page.map_err(map_err).map(|page| (rows(page), state)));
            return None;
        }
        let _ = reply.send(page.map_err(map_err).map(|page| (rows(page), open_state)));
        // The result stays open: serve fetches until something else comes.
        loop {
            match commands.recv().await {
                Some(Command::Fetch { page_size, reply }) => {
                    let page = reading.page(&mut result, page_size).await;
                    let more = page.as_ref().is_ok_and(|p| p.more);
                    let map_err = |e| describe(&e);
                    if more {
                        let _ = reply.send(page.map_err(map_err));
                    } else {
                        finish(result).await;
                        report_messages(conn, messages, page.as_ref().err()).await;
                        let _ = reply.send(page.map_err(map_err));
                        return None;
                    }
                }
                Some(Command::State { reply }) => {
                    let _ = reply.send(Ok(open_state));
                }
                other => {
                    stop_result(result, killer, other.as_ref()).await;
                    report_messages(conn, messages, None).await;
                    return other;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_matched_from_the_info() {
        assert_eq!(
            matched_rows("Rows matched: 1  Changed: 0  Warnings: 0", 0),
            1
        );
        assert_eq!(matched_rows("Rows matched: 12  Changed: 3", 3), 12);
        assert_eq!(matched_rows("", 2), 2);
        assert_eq!(matched_rows("Rows matched: x", 4), 4);
    }

    #[test]
    fn values_as_text_and_hex() {
        let text = cell(
            Value::Bytes(b"abc".to_vec()),
            ColumnKind::Text,
            CellValues::Full,
        );
        assert_eq!(text.as_deref(), Some("abc"));
        let bin = cell(
            Value::Bytes(vec![0x0a, 0xff]),
            ColumnKind::Binary,
            CellValues::Full,
        );
        assert_eq!(bin.as_deref(), Some("\\x0aff"));
        assert_eq!(cell(Value::NULL, ColumnKind::Text, CellValues::Full), None);
        let int = cell(Value::Int(-3), ColumnKind::Number, CellValues::Full);
        assert_eq!(int.as_deref(), Some("-3"));
    }

    #[tokio::test]
    async fn a_closed_handle_answers_with_errors() {
        let (commands, receiver) = mpsc::unbounded_channel();
        drop(receiver);
        let exec = MyExec {
            commands,
            task: tokio::spawn(async {}),
        };
        assert!(exec.is_closed());
        assert!(
            exec.execute("select 1", 1, CellValues::Full, None)
                .await
                .is_err()
        );
        assert!(exec.fetch(1).await.is_err());
        assert!(exec.batch("commit").await.is_err());
        assert!(exec.transaction_state().await.is_err());
        exec.close_result().await;
        exec.check().await;
        exec.close();
    }
}
