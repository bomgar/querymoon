//! SQLite sessions via `rusqlite` (bundled SQLite), run on blocking threads.

use super::result::{CellValues, ExecError, Outcome, Page, Problem, Severity};
use super::sqlite_exec::SqliteExec;
use super::{
    Column, Constraint, ConstraintKind, DbError, ForeignKeyTarget, Index, Relation, RelationKind,
    TransactionState, Trigger, referential_action,
};
use rusqlite::{Connection, InterruptHandle, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

pub struct SqliteSession {
    conn: Arc<Mutex<Connection>>,
    path: PathBuf,
    /// The execution connection (own worker thread), opened on first use.
    exec: tokio::sync::Mutex<Option<SqliteExec>>,
    interrupt: Arc<Mutex<Option<InterruptHandle>>>,
}

fn describe(err: &rusqlite::Error) -> DbError {
    DbError(err.to_string())
}

/// Turns a failed prepare into a problem with the statement, or an error when the
/// failure is not about the statement (busy, locked, I/O).
fn classify(err: &rusqlite::Error) -> Result<Option<Problem>, DbError> {
    use rusqlite::ErrorCode;
    let (message, position, code) = match err {
        rusqlite::Error::SqlInputError {
            error, msg, offset, ..
        } => (msg.clone(), usize::try_from(*offset).ok(), error.code),
        rusqlite::Error::SqliteFailure(error, msg) => (
            msg.clone().unwrap_or_else(|| error.to_string()),
            None,
            error.code,
        ),
        other => return Err(describe(other)),
    };
    if matches!(
        code,
        ErrorCode::DatabaseBusy
            | ErrorCode::DatabaseLocked
            | ErrorCode::SystemIoFailure
            | ErrorCode::OutOfMemory
            | ErrorCode::CannotOpen
    ) {
        return Err(DbError(message));
    }
    let syntax = ["syntax error", "incomplete input", "unrecognized token"]
        .iter()
        .any(|m| message.contains(m));
    Ok(Some(Problem {
        message,
        position,
        severity: if syntax {
            Severity::Error
        } else {
            Severity::Warning
        },
    }))
}

/// Quotes an SQL identifier (`"` doubled).
pub(super) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl SqliteSession {
    /// Opens an existing database file (never creates one: a typo in the path
    /// should be an error, not a new empty database).
    pub async fn open(path: &Path) -> Result<Self, DbError> {
        if !path.is_file() {
            return Err(DbError(format!(
                "SQLite database file not found: {}",
                path.display()
            )));
        }
        let owned = path.to_path_buf();
        let conn = tokio::task::spawn_blocking(move || {
            Connection::open_with_flags(
                &owned,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
            )
        })
        .await
        .map_err(|e| DbError(e.to_string()))?
        .map_err(|e| describe(&e))?;
        let session = Self {
            conn: Arc::new(Mutex::new(conn)),
            path: path.to_path_buf(),
            exec: tokio::sync::Mutex::new(None),
            interrupt: Arc::new(Mutex::new(None)),
        };
        // Reading the schema fails early for files that are not SQLite databases.
        session
            .with_conn(|c| {
                c.query_row("select count(*) from sqlite_schema", [], |r| {
                    r.get::<_, i64>(0)
                })
            })
            .await?;
        Ok(session)
    }

    pub(super) async fn with_conn<T, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(PoisonError::into_inner);
            f(&conn)
        })
        .await
        .map_err(|e| DbError(e.to_string()))?
        .map_err(|e| describe(&e))
    }

    pub async fn check(&self, sql: &str) -> Result<Option<Problem>, DbError> {
        let sql = sql.to_owned();
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(PoisonError::into_inner);
            match conn.prepare(&sql) {
                Ok(_) => Ok(None),
                Err(err) => classify(&err),
            }
        })
        .await
        .map_err(|e| DbError(e.to_string()))?
    }

    pub async fn catalog(&self) -> Result<super::catalog::Catalog, DbError> {
        use super::catalog::{Catalog, ColumnInfo, FunctionInfo, SchemaCatalog};
        let mut schemas = Vec::new();
        for name in self.schemas().await? {
            let mut relations = Vec::new();
            for relation in self.relations(&name).await? {
                let sql = format!(
                    "pragma {}.table_info({})",
                    quote_ident(&name),
                    quote_ident(&relation.name)
                );
                let columns = self
                    .with_conn(move |c| {
                        let mut stmt = c.prepare(&sql)?;
                        stmt.query_map([], |r| {
                            let data_type: String = r.get(2)?;
                            Ok(ColumnInfo {
                                name: r.get(1)?,
                                data_type: if data_type.is_empty() {
                                    "any".to_owned()
                                } else {
                                    data_type.to_lowercase()
                                },
                                nullable: r.get::<_, i64>(3)? == 0,
                                default: r.get(4)?,
                                primary_key: r.get::<_, i64>(5)? > 0,
                                comment: None,
                            })
                        })?
                        .collect()
                    })
                    .await?;
                relations.push(super::catalog::RelationInfo {
                    name: relation.name,
                    kind: relation.kind,
                    comment: None,
                    columns,
                });
            }
            schemas.push(SchemaCatalog { name, relations });
        }
        // Built-in functions, where SQLite can list them.
        let functions = self
            .with_conn(|c| {
                let mut stmt = c.prepare(
                    "select distinct name from pragma_function_list \
                     where name not like 'sqlite\\_%' escape '\\' order by name",
                )?;
                stmt.query_map([], |r| {
                    Ok(FunctionInfo {
                        schema: String::new(),
                        name: r.get(0)?,
                        arguments: String::new(),
                        result: String::new(),
                    })
                })?
                .collect()
            })
            .await
            .unwrap_or_default();
        Ok(Catalog {
            schemas,
            functions,
            search_path: vec!["main".to_owned()],
        })
    }

    pub async fn server_version(&self) -> Result<String, DbError> {
        self.with_conn(|c| {
            c.query_row("select sqlite_version()", [], |r| r.get::<_, String>(0))
                .map(|v| format!("SQLite {v}"))
        })
        .await
    }

    pub async fn schemas(&self) -> Result<Vec<String>, DbError> {
        self.with_conn(|c| {
            let mut stmt = c.prepare("pragma database_list")?;
            let names = stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(names.into_iter().filter(|n| n != "temp").collect())
        })
        .await
    }

    pub async fn relations(&self, schema: &str) -> Result<Vec<Relation>, DbError> {
        let sql = format!(
            "select name, type from {}.sqlite_schema \
             where type in ('table', 'view') and name not like 'sqlite\\_%' escape '\\' \
             order by name",
            quote_ident(schema)
        );
        self.with_conn(move |c| {
            let mut stmt = c.prepare(&sql)?;
            stmt.query_map([], |r| {
                let kind: String = r.get(1)?;
                let table = kind != "view";
                Ok(Relation {
                    name: r.get(0)?,
                    kind: if table {
                        RelationKind::Table
                    } else {
                        RelationKind::View
                    },
                    indexable: table,
                    materialized: false,
                })
            })?
            .collect()
        })
        .await
    }

    pub async fn columns(&self, schema: &str, relation: &str) -> Result<Vec<Column>, DbError> {
        let sql = format!(
            "pragma {}.table_info({})",
            quote_ident(schema),
            quote_ident(relation)
        );
        let fk_sql = foreign_key_list_sql(schema, relation);
        self.with_conn(move |c| {
            let foreign = foreign_keys(c, &fk_sql)?;
            let mut stmt = c.prepare(&sql)?;
            stmt.query_map([], |r| {
                let data_type: String = r.get(2)?;
                Ok(Column {
                    name: r.get(1)?,
                    data_type: if data_type.is_empty() {
                        "any".to_owned()
                    } else {
                        data_type.to_lowercase()
                    },
                    nullable: r.get::<_, i64>(3)? == 0,
                    primary_key: r.get::<_, i64>(5)? > 0,
                    foreign_key: false,
                })
            })?
            .map(|column| {
                column.map(|mut column| {
                    column.foreign_key = foreign
                        .iter()
                        .any(|fk| fk.from.iter().any(|f| f.eq_ignore_ascii_case(&column.name)));
                    column
                })
            })
            .collect()
        })
        .await
    }

    /// Whether a table is `STRICT`: there a column declared `ANY` has no
    /// affinity (elsewhere it has `NUMERIC` affinity). `false` for views and
    /// unknown tables.
    pub async fn strict(&self, schema: &str, relation: &str) -> Result<bool, DbError> {
        let (schema, relation) = (schema.to_owned(), relation.to_owned());
        self.with_conn(move |c| {
            c.query_row(
                "select \"strict\" from pragma_table_list where schema = ?1 and name = ?2",
                [&schema, &relation],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map(|strict| strict.unwrap_or(0) != 0)
        })
        .await
    }

    /// Primary key and unique constraints come from `table_info` and
    /// `index_list`, foreign keys from `foreign_key_list`: SQLite reports no
    /// names for them. Checks (with their names) are parsed from the table's SQL.
    pub async fn constraints(
        &self,
        schema: &str,
        relation: &str,
    ) -> Result<Vec<Constraint>, DbError> {
        let quoted_schema = quote_ident(schema);
        let table_info = format!(
            "pragma {quoted_schema}.table_info({})",
            quote_ident(relation)
        );
        let index_list = format!(
            "pragma {quoted_schema}.index_list({})",
            quote_ident(relation)
        );
        let fk_sql = foreign_key_list_sql(schema, relation);
        let table_sql = format!(
            "select sql from {quoted_schema}.sqlite_schema where type = 'table' and name = ?1"
        );
        let relation = relation.to_owned();
        self.with_conn(move |c| {
            let mut constraints = Vec::new();
            // Primary key columns, ordered by their position in the key.
            let mut key = c
                .prepare(&table_info)?
                .query_map([], |r| Ok((r.get::<_, i64>(5)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            key.retain(|(position, _)| *position > 0);
            key.sort_by_key(|(position, _)| *position);
            if !key.is_empty() {
                constraints.push(unnamed(
                    ConstraintKind::PrimaryKey,
                    key.into_iter().map(|(_, name)| name).collect(),
                ));
            }
            for fk in foreign_keys(c, &fk_sql)? {
                constraints.push(Constraint {
                    references: Some(ForeignKeyTarget {
                        schema: None,
                        table: fk.table,
                        columns: fk.to,
                        on_delete: referential_action(&fk.on_delete),
                        on_update: referential_action(&fk.on_update),
                    }),
                    ..unnamed(ConstraintKind::ForeignKey, fk.from)
                });
            }
            // UNIQUE constraints are the automatic indexes with origin `u`.
            let unique = c
                .prepare(&index_list)?
                .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut unique: Vec<String> = unique
                .into_iter()
                .filter(|(_, origin)| origin == "u")
                .map(|(name, _)| name)
                .collect();
            unique.sort();
            for index in unique {
                let info = format!("pragma {quoted_schema}.index_info({})", quote_ident(&index));
                let columns = c
                    .prepare(&info)?
                    .query_map([], |r| r.get::<_, Option<String>>(2))?
                    .map(|name| name.map(Option::unwrap_or_default))
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                constraints.push(unnamed(ConstraintKind::Unique, columns));
            }
            let sql: Option<String> = c
                .query_row(&table_sql, [&relation], |r| r.get(0))
                .ok()
                .flatten();
            for (name, definition) in sql.as_deref().map_or_else(Vec::new, check_constraints) {
                constraints.push(Constraint {
                    name,
                    definition: Some(definition),
                    ..unnamed(ConstraintKind::Check, Vec::new())
                });
            }
            Ok(constraints)
        })
        .await
    }

    pub async fn indexes(&self, schema: &str, relation: &str) -> Result<Vec<Index>, DbError> {
        let schema = quote_ident(schema);
        let list = format!("pragma {schema}.index_list({})", quote_ident(relation));
        self.with_conn(move |c| {
            // name, unique, origin (`c` = CREATE INDEX, `u` = UNIQUE, `pk`), partial
            let listed = c
                .prepare(&list)?
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)? != 0,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut indexes = Vec::with_capacity(listed.len());
            for (name, unique, origin, partial) in listed {
                let info = format!("pragma {schema}.index_xinfo({})", quote_ident(&name));
                // Key columns only (`key` = 1); a null name is an expression.
                let columns = c
                    .prepare(&info)?
                    .query_map([], |r| {
                        Ok((r.get::<_, Option<String>>(2)?, r.get::<_, i64>(5)? != 0))
                    })?
                    .filter_map(|row| match row {
                        Ok((name, true)) => {
                            Some(Ok(name.unwrap_or_else(|| "<expression>".to_owned())))
                        }
                        Ok((_, false)) => None,
                        Err(e) => Some(Err(e)),
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                indexes.push(Index {
                    name,
                    columns,
                    unique,
                    primary_key: origin == "pk",
                    constraint: origin != "c",
                    method: None,
                    partial,
                    predicate: None,
                });
            }
            indexes.sort_by(|a, b| {
                b.primary_key
                    .cmp(&a.primary_key)
                    .then_with(|| a.name.cmp(&b.name))
            });
            Ok(indexes)
        })
        .await
    }

    pub async fn triggers(&self, schema: &str, relation: &str) -> Result<Vec<Trigger>, DbError> {
        let sql = format!(
            "select name, sql from {}.sqlite_schema \
             where type = 'trigger' and tbl_name = ?1 collate nocase order by name",
            quote_ident(schema)
        );
        let relation = relation.to_owned();
        self.with_conn(move |c| {
            let mut stmt = c.prepare(&sql)?;
            stmt.query_map([&relation], |r| {
                let sql: Option<String> = r.get(1)?;
                let (timing, event) = trigger_timing(sql.as_deref().unwrap_or_default());
                Ok(Trigger {
                    name: r.get(0)?,
                    timing: timing.to_owned(),
                    events: vec![event.to_owned()],
                    statement: false,
                    enabled: true,
                })
            })?
            .collect()
        })
        .await
    }

    /// Handle that interrupts the statement running on the execution connection.
    pub fn interrupt_slot(&self) -> Arc<Mutex<Option<InterruptHandle>>> {
        Arc::clone(&self.interrupt)
    }

    /// Starts the execution worker if it is not running.
    async fn ensure_exec(&self, exec: &mut Option<SqliteExec>) -> Result<(), DbError> {
        if exec.is_none() {
            let (worker, interrupt) = SqliteExec::open(self.path.clone()).await?;
            *self
                .interrupt
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(interrupt);
            *exec = Some(worker);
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
    ) -> Result<Outcome, ExecError> {
        let mut exec = self.exec.lock().await;
        self.ensure_exec(&mut exec).await?;
        match exec.as_ref() {
            Some(exec) => exec.execute(sql, page_size, values).await,
            None => Err(ExecError::new("no execution connection")),
        }
    }

    /// The transaction state of the execution connection (idle before it opened).
    pub async fn transaction_state(&self) -> Result<TransactionState, DbError> {
        match self.exec.lock().await.as_ref() {
            Some(exec) => exec.transaction_state().await,
            None => Ok(TransactionState::Idle),
        }
    }

    /// Runs a transaction statement on the execution connection.
    pub async fn transaction(&self, sql: &'static str) -> Result<(), DbError> {
        let mut exec = self.exec.lock().await;
        self.ensure_exec(&mut exec).await?;
        match exec.as_ref() {
            Some(exec) => exec.transaction(sql).await,
            None => Err(DbError("no execution connection".into())),
        }
    }

    pub async fn close_result(&self) {
        if let Some(exec) = self.exec.lock().await.as_ref() {
            exec.close_result().await;
        }
    }

    pub async fn fetch(&self, page_size: usize) -> Result<Page, DbError> {
        match self.exec.lock().await.as_ref() {
            Some(exec) => exec.fetch(page_size).await,
            None => Err(DbError("nothing has been executed yet".into())),
        }
    }

    pub async fn close(self) {
        drop(self.exec.into_inner());
        let conn = self.conn;
        let _ = tokio::task::spawn_blocking(move || drop(conn)).await;
    }
}

fn unnamed(kind: ConstraintKind, columns: Vec<String>) -> Constraint {
    Constraint {
        name: None,
        kind,
        columns,
        references: None,
        definition: None,
    }
}

/// A foreign key from `pragma foreign_key_list`.
struct ForeignKey {
    from: Vec<String>,
    table: String,
    /// Empty when it references the primary key implicitly.
    to: Vec<String>,
    on_update: String,
    on_delete: String,
}

fn foreign_key_list_sql(schema: &str, relation: &str) -> String {
    format!(
        "pragma {}.foreign_key_list({})",
        quote_ident(schema),
        quote_ident(relation)
    )
}

/// The foreign keys of a table in declaration order.
fn foreign_keys(c: &Connection, sql: &str) -> rusqlite::Result<Vec<ForeignKey>> {
    // id, seq, table, from, to, on_update, on_delete, match
    let mut rows = c
        .prepare(sql)?
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // SQLite numbers the last declared foreign key 0.
    rows.sort_by_key(|row| (std::cmp::Reverse(row.0), row.1));
    let mut keys: Vec<(i64, ForeignKey)> = Vec::new();
    for (id, _, table, from, to, on_update, on_delete) in rows {
        if keys.last().is_none_or(|(last, _)| *last != id) {
            keys.push((
                id,
                ForeignKey {
                    from: Vec::new(),
                    table,
                    to: Vec::new(),
                    on_update,
                    on_delete,
                },
            ));
        }
        let (_, key) = keys.last_mut().expect("just pushed");
        key.from.push(from);
        key.to.extend(to);
    }
    Ok(keys.into_iter().map(|(_, key)| key).collect())
}

/// A token of a `CREATE TABLE` statement: its byte span, and for an identifier
/// or keyword its name and whether it was quoted.
#[derive(Debug)]
enum Token {
    Word { name: String, quoted: bool },
    Open(usize),
    Close(usize),
    Other,
}

/// Tokens of SQL as far as finding `CHECK (...)` needs: words, quoted
/// identifiers, parentheses; strings and comments are skipped over.
fn tokens(sql: &str) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    // The end of a quoted run starting at `i` with closing byte `close`,
    // where a doubled closing byte is an escape.
    let quoted_end = |i: usize, close: u8| {
        let mut j = i + 1;
        while j < bytes.len() {
            if bytes[j] == close {
                if close != b']' && bytes.get(j + 1) == Some(&close) {
                    j += 2;
                    continue;
                }
                return j + 1;
            }
            j += 1;
        }
        bytes.len()
    };
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'(' => {
                tokens.push(Token::Open(i));
                i += 1;
            }
            b')' => {
                tokens.push(Token::Close(i));
                i += 1;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i = sql[i..].find('\n').map_or(bytes.len(), |n| i + n + 1);
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = sql[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |n| i + 2 + n + 2);
            }
            b'\'' => {
                i = quoted_end(i, b'\'');
                tokens.push(Token::Other);
            }
            b'"' | b'`' | b'[' => {
                let close = if b == b'[' { b']' } else { b };
                let end = quoted_end(i, close);
                let inner = &sql[i + 1..end.saturating_sub(1).max(i + 1)];
                let doubled = char::from(close).to_string().repeat(2);
                tokens.push(Token::Word {
                    name: inner.replace(&doubled, &doubled[..1]),
                    quoted: true,
                });
                i = end;
            }
            _ if b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] >= 0x80)
                {
                    i += 1;
                }
                tokens.push(Token::Word {
                    name: sql[start..i].to_owned(),
                    quoted: false,
                });
            }
            _ if b.is_ascii_whitespace() => i += 1,
            _ => {
                tokens.push(Token::Other);
                i += 1;
            }
        }
    }
    tokens
}

/// The timing and event of a `CREATE TRIGGER` statement, e.g. `("after",
/// "update")`. Without a timing, SQLite fires before.
fn trigger_timing(sql: &str) -> (&'static str, &'static str) {
    // Quoted words never match a keyword.
    let words: Vec<String> = tokens(sql)
        .into_iter()
        .filter_map(|t| match t {
            Token::Word {
                name,
                quoted: false,
            } => Some(name.to_ascii_lowercase()),
            Token::Word { quoted: true, .. } => Some(String::new()),
            _ => None,
        })
        .collect();
    let mut rest = words
        .iter()
        .skip_while(|w| *w != "trigger")
        .skip(1)
        .peekable();
    if rest.peek().is_some_and(|w| *w == "if") {
        rest.nth(2); // if not exists
    }
    rest.next(); // the name (or its schema)
    let mut timing = "before";
    for word in rest {
        match word.as_str() {
            "before" => timing = "before",
            "after" => timing = "after",
            "instead" => timing = "instead of",
            "insert" => return (timing, "insert"),
            "update" => return (timing, "update"),
            "delete" => return (timing, "delete"),
            _ => {}
        }
    }
    (timing, "")
}

/// The `CHECK` constraints of a `CREATE TABLE` statement, column or table
/// level: the name of a `CONSTRAINT <name> CHECK` and the parenthesized
/// condition as written.
fn check_constraints(sql: &str) -> Vec<(Option<String>, String)> {
    let keyword = |token: &Token, word: &str| matches!(token, Token::Word { name, quoted: false } if name.eq_ignore_ascii_case(word));
    let tokens = tokens(sql);
    let mut checks = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let Some(Token::Open(start)) = tokens.get(i + 1) else {
            continue;
        };
        if !keyword(token, "check") {
            continue;
        }
        let mut depth = 0usize;
        let end = tokens[i + 1..].iter().find_map(|t| match t {
            Token::Open(_) => {
                depth += 1;
                None
            }
            Token::Close(at) => {
                depth -= 1;
                (depth == 0).then_some(*at)
            }
            _ => None,
        });
        let Some(end) = end else {
            continue;
        };
        let name = match (
            i.checked_sub(2).map(|j| &tokens[j]),
            i.checked_sub(1).map(|j| &tokens[j]),
        ) {
            (Some(constraint), Some(Token::Word { name, .. }))
                if keyword(constraint, "constraint") =>
            {
                Some(name.clone())
            }
            _ => None,
        };
        checks.push((name, sql[*start..=end].to_owned()));
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{ConnectTarget, Session, test_connection};

    fn sample_db(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("app.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "create table users (id integer primary key, name text not null, note);
             create table \"odd \"\"name\" (x int);
             create view active_users as select id, name from users;
             create table tags (a text, b text, primary key (a, b), unique (b)) without rowid;
             create index tags_lower on tags (lower(a), b desc) where a is not null;
             create trigger users_stamp after update of name on users
               begin update users set note = 'changed' where id = new.id; end;
             create trigger \"users guard\" before delete on USERS begin select 1; end;
             create table orders (
               id integer primary key,
               user_id int references users on delete cascade,
               tag_a text, tag_b text,
               qty int check (qty > 0), -- a check (in a comment) is not one
               note text default 'check (no)',
               constraint \"pair ok\" check (tag_a <> tag_b or (tag_a is null)),
               foreign key (tag_a, tag_b) references tags (a, b) on update set null
             );",
        )
        .unwrap();
        path
    }

    #[test]
    fn reads_trigger_timing_and_event() {
        assert_eq!(
            trigger_timing("CREATE TRIGGER t AFTER UPDATE OF a ON x BEGIN SELECT 1; END"),
            ("after", "update")
        );
        assert_eq!(
            trigger_timing(
                "create temp trigger if not exists main.\"insert\" delete on x begin end"
            ),
            ("before", "delete")
        );
        assert_eq!(
            trigger_timing("create trigger \"after\" instead of insert on v begin end"),
            ("instead of", "insert")
        );
        assert_eq!(trigger_timing("garbage"), ("before", ""));
    }

    #[test]
    fn quotes_identifiers() {
        assert_eq!(quote_ident("a"), "\"a\"");
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
    }

    #[tokio::test]
    async fn reads_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample_db(dir.path());
        let session = Session::connect(&ConnectTarget::Sqlite { path })
            .await
            .unwrap();
        assert!(
            session
                .server_version()
                .await
                .unwrap()
                .starts_with("SQLite 3.")
        );
        assert_eq!(session.schemas().await.unwrap(), ["main"]);
        assert_eq!(
            session.relations("main").await.unwrap(),
            vec![
                Relation {
                    name: "active_users".into(),
                    kind: RelationKind::View,
                    indexable: false,
                    materialized: false,
                },
                Relation {
                    name: "odd \"name".into(),
                    kind: RelationKind::Table,
                    indexable: true,
                    materialized: false,
                },
                Relation {
                    name: "orders".into(),
                    kind: RelationKind::Table,
                    indexable: true,
                    materialized: false,
                },
                Relation {
                    name: "tags".into(),
                    kind: RelationKind::Table,
                    indexable: true,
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
        let column = |name: &str, data_type: &str, nullable, primary_key| Column {
            name: name.into(),
            data_type: data_type.into(),
            nullable,
            primary_key,
            foreign_key: false,
        };
        assert_eq!(
            session.columns("main", "users").await.unwrap(),
            vec![
                column("id", "integer", true, true),
                column("name", "text", false, false),
                column("note", "any", true, false),
            ]
        );
        assert_eq!(
            session.columns("main", "odd \"name").await.unwrap().len(),
            1
        );
        let index = |name: &str, columns: &[&str]| Index {
            name: name.into(),
            columns: columns.iter().map(|c| (*c).to_owned()).collect(),
            unique: true,
            primary_key: false,
            constraint: true,
            method: None,
            partial: false,
            predicate: None,
        };
        assert_eq!(
            session.indexes("main", "tags").await.unwrap(),
            vec![
                Index {
                    primary_key: true,
                    ..index("sqlite_autoindex_tags_1", &["a", "b"])
                },
                index("sqlite_autoindex_tags_2", &["b"]),
                Index {
                    unique: false,
                    constraint: false,
                    partial: true,
                    ..index("tags_lower", &["<expression>", "b"])
                },
            ]
        );
        // An INTEGER PRIMARY KEY is the rowid: no index.
        assert_eq!(session.indexes("main", "users").await.unwrap(), vec![]);
        assert_eq!(
            session.indexes("main", "active_users").await.unwrap(),
            vec![]
        );
        session.close().await;
    }

    #[tokio::test]
    async fn reads_triggers_and_has_no_routines_or_sequences() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample_db(dir.path());
        let session = Session::connect(&ConnectTarget::Sqlite { path })
            .await
            .unwrap();
        let trigger = |name: &str, timing: &str, event: &str| Trigger {
            name: name.into(),
            timing: timing.into(),
            events: vec![event.into()],
            statement: false,
            enabled: true,
        };
        assert_eq!(
            session.triggers("main", "users").await.unwrap(),
            vec![
                trigger("users guard", "before", "delete"),
                trigger("users_stamp", "after", "update"),
            ]
        );
        assert_eq!(session.triggers("main", "tags").await.unwrap(), vec![]);
        assert_eq!(session.routines("main").await.unwrap(), vec![]);
        assert_eq!(session.sequences("main").await.unwrap(), vec![]);
        session.close().await;
    }

    #[tokio::test]
    async fn reads_constraints() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample_db(dir.path());
        let session = Session::connect(&ConnectTarget::Sqlite { path })
            .await
            .unwrap();
        let foreign: Vec<_> = session
            .columns("main", "orders")
            .await
            .unwrap()
            .into_iter()
            .filter(|c| c.foreign_key)
            .map(|c| c.name)
            .collect();
        assert_eq!(foreign, ["user_id", "tag_a", "tag_b"]);
        let target = |table: &str, columns: &[&str]| ForeignKeyTarget {
            schema: None,
            table: table.into(),
            columns: columns.iter().map(|c| (*c).to_owned()).collect(),
            on_delete: None,
            on_update: None,
        };
        let strings = |v: &[&str]| v.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            session.constraints("main", "orders").await.unwrap(),
            vec![
                unnamed(ConstraintKind::PrimaryKey, strings(&["id"])),
                Constraint {
                    references: Some(ForeignKeyTarget {
                        on_delete: Some("cascade".into()),
                        ..target("users", &[])
                    }),
                    ..unnamed(ConstraintKind::ForeignKey, strings(&["user_id"]))
                },
                Constraint {
                    references: Some(ForeignKeyTarget {
                        on_update: Some("set null".into()),
                        ..target("tags", &["a", "b"])
                    }),
                    ..unnamed(ConstraintKind::ForeignKey, strings(&["tag_a", "tag_b"]))
                },
                Constraint {
                    definition: Some("(qty > 0)".into()),
                    ..unnamed(ConstraintKind::Check, vec![])
                },
                Constraint {
                    name: Some("pair ok".into()),
                    definition: Some("(tag_a <> tag_b or (tag_a is null))".into()),
                    ..unnamed(ConstraintKind::Check, vec![])
                },
            ]
        );
        session.close().await;
    }

    #[tokio::test]
    async fn reads_composite_and_unique_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample_db(dir.path());
        let session = Session::connect(&ConnectTarget::Sqlite { path })
            .await
            .unwrap();
        assert_eq!(
            session.constraints("main", "tags").await.unwrap(),
            vec![
                unnamed(ConstraintKind::PrimaryKey, vec!["a".into(), "b".into()]),
                unnamed(ConstraintKind::Unique, vec!["b".into()]),
            ]
        );
        assert_eq!(
            session.constraints("main", "active_users").await.unwrap(),
            vec![]
        );
        session.close().await;
    }

    #[test]
    fn finds_check_constraints() {
        assert_eq!(
            check_constraints(
                "create table t (a int check(a>0), [b] text constraint `b ``x` check (b <> ')'), \
                 \"check\" int, /* check (c) */ constraint [n] check ((a + 1) * 2 > 0))"
            ),
            vec![
                (None, "(a>0)".to_owned()),
                (Some("b `x".to_owned()), "(b <> ')')".to_owned()),
                (Some("n".to_owned()), "((a + 1) * 2 > 0)".to_owned()),
            ]
        );
        // Unbalanced or without a condition: ignored.
        assert_eq!(check_constraints("create table t (a check (a > 0"), vec![]);
        assert_eq!(check_constraints("create table t (a int check)"), vec![]);
    }

    #[tokio::test]
    async fn missing_file_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("typo.db");
        let err = test_connection(&ConnectTarget::Sqlite { path: path.clone() })
            .await
            .unwrap_err();
        assert!(err.message.contains("not found"), "{err}");
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn non_database_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(
            &path,
            "definitely not a database, just some text padding it out",
        )
        .unwrap();
        let Err(err) = Session::connect(&ConnectTarget::Sqlite { path }).await else {
            panic!("should fail");
        };
        assert!(err.message.contains("not a database"), "{err}");
    }

    #[tokio::test]
    async fn tells_strict_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample_db(dir.path());
        Connection::open(&path)
            .unwrap()
            .execute_batch("create table s (id integer primary key, v any) strict")
            .unwrap();
        let session = Session::connect(&ConnectTarget::Sqlite { path })
            .await
            .unwrap();
        assert!(session.strict("main", "s").await.unwrap());
        assert!(!session.strict("main", "users").await.unwrap());
        assert!(!session.strict("main", "active_users").await.unwrap());
        assert!(!session.strict("main", "gone").await.unwrap());
        session.close().await;
    }

    #[tokio::test]
    async fn unknown_schema_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample_db(dir.path());
        let session = Session::connect(&ConnectTarget::Sqlite { path })
            .await
            .unwrap();
        assert!(session.relations("nope").await.is_err());
        session.close().await;
    }

    #[tokio::test]
    async fn test_connection_reports_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample_db(dir.path());
        let version = test_connection(&ConnectTarget::Sqlite { path })
            .await
            .unwrap();
        assert!(version.starts_with("SQLite"), "{version}");
    }
}
