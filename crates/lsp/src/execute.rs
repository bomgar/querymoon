//! Running SQL from a document: what to run (the plan), the interface to the app
//! that executes it, and turning failures into diagnostics.

use crate::position::{Encoding, offset_of, position_of};
use querymoon_db::config::{ConnectionId, UnfilteredWrites};
pub use querymoon_db::driver::{Problem, Severity};
use querymoon_db::split::{Dialect, split, statement_at};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use tower_lsp_server::ls_types::{Diagnostic, DiagnosticSeverity, Position, Range};

/// Plan and run commands take one [`RunArgs`].
pub const EXPLAIN_COMMAND: &str = "querymoon.explain";
pub const ANALYZE_COMMAND: &str = "querymoon.explainAnalyze";
pub const RUN_COMMAND: &str = "querymoon.run";
/// Command that cancels the running SQL of a document; arguments: one [`CancelArgs`].
pub const CANCEL_COMMAND: &str = "querymoon.cancel";

/// Command that commits the transaction of a document's connection; arguments:
/// one [`DocumentArgs`].
pub const COMMIT_COMMAND: &str = "querymoon.commit";
/// Command that rolls back the transaction of a document's connection.
pub const ROLLBACK_COMMAND: &str = "querymoon.rollback";
/// Command that switches auto-commit of a document's connection on or off.
pub const TOGGLE_AUTO_COMMIT_COMMAND: &str = "querymoon.toggleAutoCommit";

/// Command that applies edited result cells shown in Neovim's preview;
/// arguments: one [`EditsArgs`].
pub const APPLY_EDITS_COMMAND: &str = "querymoon.applyEdits";
/// Command that closes that preview without applying the edits.
pub const ABORT_EDITS_COMMAND: &str = "querymoon.abortEdits";

/// Arguments of [`APPLY_EDITS_COMMAND`] and [`ABORT_EDITS_COMMAND`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditsArgs {
    /// The edits' id, as the app gave it to the preview.
    pub id: u64,
}

/// A transaction action on a connection's session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionAction {
    Commit,
    Rollback,
    ToggleAutoCommit,
}

impl TransactionAction {
    /// The action a command stands for.
    #[must_use]
    pub fn of_command(command: &str) -> Option<Self> {
        match command {
            COMMIT_COMMAND => Some(Self::Commit),
            ROLLBACK_COMMAND => Some(Self::Rollback),
            TOGGLE_AUTO_COMMIT_COMMAND => Some(Self::ToggleAutoCommit),
            _ => None,
        }
    }
}

/// What to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunMode {
    /// The statement at `position`.
    Statement,
    /// The statements in `range`.
    Selection,
    /// The whole document.
    Buffer,
}

/// Arguments of [`RUN_COMMAND`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunArgs {
    pub uri: String,
    pub mode: RunMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
    /// Length of the buffer's first line in UTF-8, without its line ending. It
    /// shows which line endings the document text has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_line_bytes: Option<usize>,
}

/// Whether the lines of `text` end with `\r\n` (a `fileformat=dos` buffer).
/// Otherwise a `\r` before a `\n` is part of the SQL.
fn has_dos_line_endings(text: &str, first_line_bytes: Option<usize>) -> bool {
    let ending = first_line_bytes.and_then(|len| text.find('\n')?.checked_sub(len));
    match ending {
        Some(0) => false,
        Some(1) => true,
        // Not said, or not about this text. Only a dos buffer has no bare \n.
        _ => text.matches('\n').count() == text.matches("\r\n").count(),
    }
}

/// Arguments of commands about a document's connection ([`CANCEL_COMMAND`],
/// [`COMMIT_COMMAND`], ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentArgs {
    pub uri: String,
}

/// Arguments of [`CANCEL_COMMAND`].
pub type CancelArgs = DocumentArgs;

/// One statement to run, located in the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedStatement {
    /// Source including comments and the delimiter, with `\n` line endings, for
    /// recall only.
    pub original: String,
    pub sql: String,
    /// Byte offset of the statement in the document.
    pub start: usize,
}

/// Why nothing can be run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("No SQL statement at the cursor")]
    NoStatementAtCursor,
    #[error("The selection contains no SQL statement")]
    EmptySelection,
    #[error("The file contains no SQL statement")]
    EmptyBuffer,
    #[error("{0} needs a {1}")]
    MissingArgument(&'static str, &'static str),
}

/// Works out the statements to run.
///
/// # Errors
///
/// There is nothing to run, or the mode's position/range is missing.
pub fn plan(
    text: &str,
    dialect: Dialect,
    args: &RunArgs,
    encoding: Encoding,
) -> Result<Vec<PlannedStatement>, PlanError> {
    let dos = has_dos_line_endings(text, args.first_line_bytes);
    let located =
        |base: usize, source: &str, statements: &[querymoon_db::split::Statement], index: usize| {
            let s = &statements[index];
            // Keep comments and delimiters for recall. A comment after a delimiter
            // on the same line belongs to that statement; later lines lead the next.
            let boundary = |i: usize| {
                let end = statements[i].end;
                let Some(next) = statements.get(i + 1) else {
                    return source.len();
                };
                let gap = &source[end..next.range.start];
                end + querymoon_db::split::trailing_comment_end(gap, dialect)
            };
            let start = index.checked_sub(1).map_or(0, boundary);
            let original = source[start..boundary(index)].trim_matches(['\r', '\n']);
            PlannedStatement {
                // Recall uses the target buffer's own line endings, so the same SQL
                // is one history entry whatever the source's `fileformat`.
                original: if dos {
                    original.replace("\r\n", "\n")
                } else {
                    original.to_owned()
                },
                sql: s.text(source).to_owned(),
                start: base + s.range.start,
            }
        };
    let all = |base, source: &str| {
        let statements = split(source, dialect);
        (0..statements.len())
            .map(|i| located(base, source, &statements, i))
            .collect::<Vec<_>>()
    };
    match args.mode {
        RunMode::Statement => {
            let position = args.position.ok_or(PlanError::MissingArgument(
                "running a statement",
                "position",
            ))?;
            let offset = offset_of(text, position, encoding);
            let statements = split(text, dialect);
            let index =
                statement_at(text, &statements, offset).ok_or(PlanError::NoStatementAtCursor)?;
            Ok(vec![located(0, text, &statements, index)])
        }
        RunMode::Selection => {
            let range = args
                .range
                .ok_or(PlanError::MissingArgument("running a selection", "range"))?;
            let start = offset_of(text, range.start, encoding);
            let end = offset_of(text, range.end, encoding).max(start);
            let selected = &text[start..end];
            let planned = all(start, selected);
            if planned.is_empty() {
                Err(PlanError::EmptySelection)
            } else {
                Ok(planned)
            }
        }
        RunMode::Buffer => {
            let planned = all(0, text);
            if planned.is_empty() {
                Err(PlanError::EmptyBuffer)
            } else {
                Ok(planned)
            }
        }
    }
}

/// A boxed future, for the object-safe [`Executor`] trait.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A run handed to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    pub explain: Option<querymoon_db::explain::Mode>,
    pub uri: String,
    pub path: Option<PathBuf>,
    pub connection: ConnectionId,
    pub statements: Vec<String>,
    pub originals: Vec<String>,
    /// Set when the user confirmed writes without `WHERE`.
    pub confirmed: Option<Confirmed>,
}

/// How a connection treats an `UPDATE` or `DELETE` without `WHERE` now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteCheck {
    /// Its setting; `Allow` also when the user said so for this session.
    pub setting: UnfilteredWrites,
    /// The connection's name for users.
    pub label: String,
    /// Identifies what the connection points at (see [`Confirmed::target`]).
    pub target: u64,
}

/// The user's confirmation of a run with writes without `WHERE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confirmed {
    /// [`WriteCheck::target`] when the user was asked. The run is rejected if
    /// the connection has changed since (session ended, other database or
    /// config): the user confirmed it for what was shown.
    pub target: u64,
    /// Do not ask again until the session ends.
    pub remember: bool,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// Every statement ran.
    Completed,
    /// Statement `index` failed; later statements did not run. `position` is a
    /// byte offset into that statement.
    Failed {
        index: usize,
        message: String,
        position: Option<usize>,
    },
    /// The run was cancelled.
    Cancelled,
    /// The run did not start (e.g. the connection is busy or unreachable).
    Rejected(String),
}

/// Reports which statement (by index) is starting.
pub type ProgressSink = tokio::sync::mpsc::UnboundedSender<usize>;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HistoryAction {
    List,
    All,
    Clear,
}

#[derive(Debug, Serialize)]
pub struct HistoryEntry {
    pub sql: String,
    pub timestamp: i64,
    pub duration: u64,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    pub count: u64,
}

/// Executes runs; implemented by the app, which owns the connections and shows
/// the results.
pub trait Executor: Send + Sync + 'static {
    fn history(
        &self,
        _connection: ConnectionId,
        _action: HistoryAction,
    ) -> BoxFuture<'_, Result<Vec<HistoryEntry>, String>> {
        Box::pin(async { Err("Query history is disabled".into()) })
    }

    /// The dialect of a connection (from its config; does not connect).
    ///
    /// # Errors
    ///
    /// The connection does not exist or its config is invalid.
    fn dialect(&self, connection: &ConnectionId) -> Result<Dialect, String>;

    /// How a connection treats writes without `WHERE` (does not connect).
    ///
    /// # Errors
    ///
    /// The connection does not exist or its config is invalid.
    fn write_check(&self, connection: &ConnectionId) -> Result<WriteCheck, String>;

    fn supports_analyze<'a>(&'a self, connection: &'a ConnectionId) -> BoxFuture<'a, bool> {
        Box::pin(async move { matches!(self.dialect(connection), Ok(Dialect::Postgres)) })
    }

    /// Runs the statements in order, stopping at the first failure.
    fn run(&self, request: RunRequest, progress: ProgressSink) -> BoxFuture<'_, RunOutcome>;

    /// Cancels the run on a connection, if one is running.
    fn cancel(&self, connection: &ConnectionId) -> BoxFuture<'_, ()>;

    /// Commits, rolls back or toggles auto-commit on a connection's session;
    /// returns a message for the user.
    ///
    /// # Errors
    ///
    /// The action failed (busy connection, failed transaction, database error).
    fn transaction(
        &self,
        connection: &ConnectionId,
        action: TransactionAction,
    ) -> BoxFuture<'_, Result<String, String>>;

    /// Applies the edited result cells waiting in Neovim's preview under
    /// `id` (see [`APPLY_EDITS_COMMAND`]); returns a message for the user.
    ///
    /// # Errors
    ///
    /// Nothing was saved (conflict, database error, busy connection, or the
    /// edits are no longer waiting); the message says why.
    fn apply_edits(&self, id: u64) -> BoxFuture<'_, Result<String, String>>;

    /// Drops the edits waiting under `id` without applying them.
    ///
    /// # Errors
    ///
    /// They are not waiting (any more).
    fn abort_edits(&self, id: u64) -> BoxFuture<'_, Result<String, String>>;

    /// The schema catalog of a connection (cached by the app; may connect).
    fn catalog(
        &self,
        connection: &ConnectionId,
    ) -> BoxFuture<'_, Result<std::sync::Arc<querymoon_db::driver::catalog::Catalog>, String>>;

    /// Shows a table or view in the connection tree.
    fn reveal(&self, connection: &ConnectionId, schema: &str, relation: &str);

    /// Checks statements without running them (one result per statement).
    fn check(
        &self,
        connection: &ConnectionId,
        statements: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<Option<Problem>>, CheckUnavailable>>;
}

/// Why statements could not be checked. `notice` is a message for the user, set
/// only the first time (a failing connection is not reported on every keystroke).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckUnavailable {
    pub notice: Option<String>,
}

/// Name of the diagnostics' source.
pub const DIAGNOSTIC_SOURCE: &str = "querymoon";

/// The diagnostic for a failed statement: at the token the database points at,
/// or over the whole statement.
#[must_use]
pub fn failure_diagnostic(
    text: &str,
    statement: &PlannedStatement,
    message: &str,
    position: Option<usize>,
    encoding: Encoding,
) -> Diagnostic {
    statement_diagnostic(
        text,
        statement.start,
        statement.sql.len(),
        message,
        position,
        DiagnosticSeverity::ERROR,
        encoding,
    )
}

/// A diagnostic for the statement at `start` (`len` bytes) in `text`: at the token
/// at `position` (byte offset into the statement), or over the whole statement.
#[must_use]
pub fn statement_diagnostic(
    text: &str,
    start: usize,
    len: usize,
    message: &str,
    position: Option<usize>,
    severity: DiagnosticSeverity,
    encoding: Encoding,
) -> Diagnostic {
    let statement_end = start + len;
    let (from, to) = match position.filter(|&p| p < len && text.is_char_boundary(start + p)) {
        Some(p) => {
            let from = start + p;
            let token = text[from..statement_end]
                .char_indices()
                .find(|&(i, c)| i > 0 && !(c.is_alphanumeric() || c == '_'))
                .map_or(statement_end, |(i, _)| from + i);
            (from, token)
        }
        None => (start, statement_end),
    };
    Diagnostic {
        range: Range::new(
            position_of(text, from, encoding),
            position_of(text, to, encoding),
        ),
        severity: Some(severity),
        source: Some(DIAGNOSTIC_SOURCE.to_owned()),
        message: message.to_owned(),
        ..Diagnostic::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "select 1;\nselect * frm t;\n\nselect 3";

    fn args(mode: RunMode) -> RunArgs {
        RunArgs {
            uri: "file:///q.sql".into(),
            mode,
            position: None,
            range: None,
            first_line_bytes: None,
        }
    }

    fn sqls(planned: &[PlannedStatement]) -> Vec<&str> {
        planned.iter().map(|p| p.sql.as_str()).collect()
    }

    #[test]
    fn history_keeps_trailing_block_comments_with_their_statement() {
        for comment in ["/* first */", "/* first\n /* nested */ end */"] {
            let text = format!("select 1; {comment}\nselect 2;");
            let plans = plan(
                &text,
                Dialect::Postgres,
                &args(RunMode::Buffer),
                Encoding::Utf8,
            )
            .unwrap();
            assert_eq!(plans[0].original, format!("select 1; {comment}"));
            assert_eq!(plans[1].original, "select 2;");
        }
    }

    #[test]
    fn history_preserves_source_for_each_statement() {
        let text = "select 1; -- first\n-- comment\n  select  2\n as two;\nselect 3";
        let mut a = args(RunMode::Statement);
        a.position = Some(Position::new(2, 4));
        let one = plan(text, Dialect::Postgres, &a, Encoding::Utf16).unwrap();
        let all = plan(
            text,
            Dialect::Postgres,
            &args(RunMode::Buffer),
            Encoding::Utf16,
        )
        .unwrap();
        assert_eq!(all[0].original, "select 1; -- first");
        assert_eq!(one[0], all[1]);
        assert_eq!(one[0].original, "-- comment\n  select  2\n as two;");
        assert_eq!(one[0].sql, "select  2\n as two");
    }

    #[test]
    fn history_normalizes_line_endings_but_execution_does_not() {
        // Each line loses one \r; the others are part of the string.
        let text = "select 1;\r\n-- c\r\nselect 'a\rb\r\r\nc'\r\n as two;\r\n";
        let plans = plan(
            text,
            Dialect::Postgres,
            &args(RunMode::Buffer),
            Encoding::Utf16,
        )
        .unwrap();
        assert_eq!(plans[1].original, "-- c\nselect 'a\rb\r\nc'\n as two;");
        assert_eq!(plans[1].sql, "select 'a\rb\r\r\nc'\r\n as two");
        assert_eq!(plans[1].start, text.find("select 'a").unwrap());

        // In a unix buffer the \r is part of the string.
        let text = "select 'a\r\nb';\n";
        let mut args = args(RunMode::Buffer);
        let plans = plan(text, Dialect::Postgres, &args, Encoding::Utf16).unwrap();
        assert_eq!(plans[0].original, "select 'a\r\nb';");
        // Without a final newline only the client can tell.
        args.first_line_bytes = Some("select 'a\r".len());
        let text = text.trim_end();
        let plans = plan(text, Dialect::Postgres, &args, Encoding::Utf16).unwrap();
        assert_eq!(plans[0].original, text);
    }

    #[test]
    fn the_first_line_shows_the_line_endings() {
        for (text, first_line, dos) in [
            ("a\r\nb", Some("a"), true),
            ("a\r\nb", Some("a\r"), false),
            ("a\r\r\nb\r\n", Some("a\r"), true),
            ("ä\r\nb", Some("ä"), true),
            ("\r\nb", Some(""), true),
            ("a\nb\r\n", Some("a"), false),
            // No line ending, or another text: guessed.
            ("a", Some("a"), true),
            ("a\r\nb", Some("another"), true),
            ("abc\nb\r\n", Some("a"), false),
            ("a\r\nb", None, true),
            ("a\r\nb\n", None, false),
        ] {
            let len = first_line.map(str::len);
            assert_eq!(
                has_dos_line_endings(text, len),
                dos,
                "{text:?} {first_line:?}"
            );
        }
    }

    #[test]
    fn plans_the_statement_at_the_cursor() {
        let mut a = args(RunMode::Statement);
        a.position = Some(Position::new(1, 3));
        let planned = plan(TEXT, Dialect::Postgres, &a, Encoding::Utf16).unwrap();
        assert_eq!(sqls(&planned), ["select * frm t"]);
        assert_eq!(planned[0].start, 10);
        a.position = Some(Position::new(2, 0));
        assert_eq!(
            plan(TEXT, Dialect::Postgres, &a, Encoding::Utf16),
            Err(PlanError::NoStatementAtCursor)
        );
        a.position = None;
        assert!(matches!(
            plan(TEXT, Dialect::Postgres, &a, Encoding::Utf16),
            Err(PlanError::MissingArgument(..))
        ));
    }

    #[test]
    fn mariadb_executable_comments_survive_planning_for_validation() {
        use querymoon_db::explain::{Mode, validate};
        let mut cursor = args(RunMode::Statement);
        cursor.position = Some(Position::new(0, 3));
        for sql in [
            "select * from t /*M! WHERE id = 1 */",
            "/*M! SQL */ select 1",
        ] {
            let planned = plan(sql, Dialect::Mysql, &cursor, Encoding::Utf8).unwrap();
            assert_eq!(sqls(&planned), [sql]);
            for mode in [Mode::Estimate, Mode::Analyze] {
                assert!(validate(&planned[0].sql, Dialect::Mysql, mode).is_err());
            }
        }
        let mut selection = args(RunMode::Selection);
        selection.range = Some(Range::new(Position::new(0, 0), Position::new(1, 0)));
        let planned = plan(
            "select 1; /*M! SELECT 2 */;",
            Dialect::Mysql,
            &selection,
            Encoding::Utf8,
        )
        .unwrap();
        assert_eq!(sqls(&planned), ["select 1", "/*M! SELECT 2 */"]);
    }

    #[test]
    fn plans_selections() {
        let mut a = args(RunMode::Selection);
        a.range = Some(Range::new(Position::new(0, 7), Position::new(3, 0)));
        let planned = plan(TEXT, Dialect::Postgres, &a, Encoding::Utf8).unwrap();
        // A partial selection runs exactly what is selected.
        assert_eq!(sqls(&planned), ["1", "select * frm t"]);
        assert_eq!(planned[1].start, 10);
        a.range = Some(Range::new(Position::new(2, 0), Position::new(2, 0)));
        assert_eq!(
            plan(TEXT, Dialect::Postgres, &a, Encoding::Utf8),
            Err(PlanError::EmptySelection)
        );
        // An inverted range is empty, not a panic.
        a.range = Some(Range::new(Position::new(1, 5), Position::new(0, 0)));
        assert_eq!(
            plan(TEXT, Dialect::Postgres, &a, Encoding::Utf8),
            Err(PlanError::EmptySelection)
        );
        a.range = None;
        assert!(plan(TEXT, Dialect::Postgres, &a, Encoding::Utf8).is_err());
    }

    #[test]
    fn plans_the_whole_buffer() {
        let planned = plan(
            TEXT,
            Dialect::Sqlite,
            &args(RunMode::Buffer),
            Encoding::Utf8,
        )
        .unwrap();
        assert_eq!(sqls(&planned), ["select 1", "select * frm t", "select 3"]);
        assert_eq!(
            plan(
                " -- nothing\n",
                Dialect::Sqlite,
                &args(RunMode::Buffer),
                Encoding::Utf8
            ),
            Err(PlanError::EmptyBuffer)
        );
        assert_eq!(
            PlanError::EmptyBuffer.to_string(),
            "The file contains no SQL statement"
        );
    }

    #[test]
    fn diagnostics_cover_the_token_or_the_statement() {
        let statement = PlannedStatement {
            sql: "select * frm t".into(),
            original: "select * frm t".into(),
            start: 10,
        };
        let at = failure_diagnostic(TEXT, &statement, "syntax error", Some(9), Encoding::Utf16);
        assert_eq!(
            at.range,
            Range::new(Position::new(1, 9), Position::new(1, 12))
        );
        assert_eq!(at.severity, Some(DiagnosticSeverity::ERROR));
        assert_eq!(at.source.as_deref(), Some("querymoon"));
        assert_eq!(at.message, "syntax error");
        let whole = failure_diagnostic(TEXT, &statement, "boom", None, Encoding::Utf16);
        assert_eq!(
            whole.range,
            Range::new(Position::new(1, 0), Position::new(1, 14))
        );
        // A token at the statement's end runs to the end.
        let last = failure_diagnostic(TEXT, &statement, "x", Some(13), Encoding::Utf16);
        assert_eq!(last.range.end, Position::new(1, 14));
        // A position outside the statement falls back to the statement.
        let outside = failure_diagnostic(TEXT, &statement, "x", Some(99), Encoding::Utf16);
        assert_eq!(outside.range, whole.range);
    }

    #[test]
    fn run_args_use_camel_case() {
        let parsed: RunArgs = serde_json::from_value(serde_json::json!({
            "uri": "file:///a.sql", "mode": "selection",
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 1, "character": 0}}
        }))
        .unwrap();
        assert_eq!(parsed.mode, RunMode::Selection);
        assert!(parsed.position.is_none());
        let json = serde_json::to_value(args(RunMode::Buffer)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"uri": "file:///q.sql", "mode": "buffer"})
        );
    }
}
