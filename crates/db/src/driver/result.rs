//! Results of executing SQL: columns, pages of rows, outcomes and errors.

use serde::Serialize;

/// How a column's values should be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ColumnKind {
    Number,
    Bool,
    Text,
    Json,
    Binary,
    Temporal,
}

/// A column of a result set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ResultColumn {
    pub name: String,
    /// The database's type name (e.g. `int4`, `text`); empty when unknown.
    pub data_type: String,
    pub kind: ColumnKind,
    /// Where its values come from, if the database says (a table's column; not
    /// for expressions). Kept in the backend for editing, not sent to the UI.
    #[serde(skip)]
    pub origin: Option<ColumnOrigin>,
}

/// The table column a result column comes from, as the database reports it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ColumnOrigin {
    /// PostgreSQL: the table's oid and the column's number (`attnum`).
    Oid { table: u32, column: i16 },
    /// MySQL / MariaDB and SQLite: names (SQLite's schema is the database name,
    /// e.g. `main`; its `rowid` is the column `rowid`).
    Named {
        schema: String,
        table: String,
        column: String,
    },
}

/// A table column by name (a [`ColumnOrigin`] resolved).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceColumn {
    pub schema: String,
    pub table: String,
    pub column: String,
}

/// A cell as the database formats it; `None` is SQL `NULL`. Numbers are text so
/// no precision is lost on the way to the UI.
pub type Cell = Option<String>;

/// Cells longer than this many characters are cut when values are
/// [`CellValues::Clipped`] (the grid is for looking, not for transferring huge
/// values).
pub const MAX_CELL_CHARS: usize = 10_000;

/// Largest allowed page size.
pub const MAX_PAGE_SIZE: usize = 10_000;

/// At most this many rows of a data-modifying statement's result (`INSERT ...
/// RETURNING`) are kept. The statement always runs to completion (so autocommit
/// commits it and its locks are released); further rows are counted in
/// [`Page::rows_dropped`].
pub const MAX_MODIFYING_ROWS: usize = MAX_PAGE_SIZE;

/// Whether long cell values are cut. The grid shows clipped values; export
/// writes them in full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellValues {
    /// Text is cut to [`MAX_CELL_CHARS`] characters, bytes to half as many, the
    /// cut marked with `…`.
    #[default]
    Clipped,
    /// Values as the database delivers them.
    Full,
}

impl CellValues {
    /// `text`, cut to [`MAX_CELL_CHARS`] characters (marked with `…`) when clipped.
    #[must_use]
    pub fn text(self, mut text: String) -> String {
        if self == Self::Clipped
            && let Some((index, _)) = text.char_indices().nth(MAX_CELL_CHARS)
        {
            text.truncate(index);
            text.push('…');
        }
        text
    }

    /// Formats bytes like PostgreSQL's `bytea` hex output (`\x0aff`), cut when
    /// clipped.
    #[must_use]
    pub fn hex(self, bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        let shown = match self {
            Self::Clipped => &bytes[..bytes.len().min(MAX_CELL_CHARS / 2)],
            Self::Full => bytes,
        };
        let mut text = String::with_capacity(2 + shown.len() * 2);
        text.push_str("\\x");
        for b in shown {
            let _ = write!(text, "{b:02x}");
        }
        if shown.len() < bytes.len() {
            text.push('…');
        }
        text
    }

    /// Whether a value shown in the grid was cut by [`text`](Self::text) or
    /// [`hex`](Self::hex) when clipped: a value that is cut is longer than any
    /// shown in full, so the shape is enough to tell.
    #[must_use]
    pub fn is_clipped(shown: &str) -> bool {
        if !shown.ends_with('…') {
            return false;
        }
        let chars = shown.chars().count();
        // Text: `MAX_CELL_CHARS` characters; bytes: `\x` and two hex digits
        // for each of `MAX_CELL_CHARS / 2` bytes.
        chars == MAX_CELL_CHARS + 1
            || (chars == 2 + 2 * (MAX_CELL_CHARS / 2) + 1 && shown.starts_with("\\x"))
    }
}

/// A page of rows; `more` says whether further rows can be fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub rows: Vec<Vec<Cell>>,
    pub more: bool,
    /// Rows the statement returned beyond the kept ones, which were read and
    /// dropped. Only data-modifying statements have them (they always run to
    /// completion, see [`MAX_MODIFYING_ROWS`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rows_dropped: Option<u64>,
}

impl Page {
    /// A page without dropped rows.
    #[must_use]
    pub fn new(rows: Vec<Vec<Cell>>, more: bool) -> Self {
        Self {
            rows,
            more,
            rows_dropped: None,
        }
    }
}

/// What executing one statement produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum Outcome {
    /// A result set: its columns and the first page.
    Rows {
        columns: Vec<ResultColumn>,
        page: Page,
    },
    /// A statement without a result set.
    Done {
        /// The statement's command, e.g. `INSERT` or `CREATE`.
        command: String,
        /// Rows changed, for commands where that is meaningful.
        rows_affected: Option<u64>,
    },
}

/// An error from executing a statement.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ExecError {
    pub message: String,
    /// Byte offset into the statement text the database points at, if any.
    pub position: Option<usize>,
}

impl ExecError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            position: None,
        }
    }
}

impl From<super::DbError> for ExecError {
    fn from(err: super::DbError) -> Self {
        Self::new(err.0)
    }
}

/// How serious a problem found by [`check`](super::Session::check) is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    /// The statement cannot be parsed.
    Error,
    /// It parses, but something else is off (e.g. an unknown table), which may be
    /// fine once earlier statements have run.
    Warning,
}

/// A problem with a statement, found without running it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    /// Byte offset into the statement text, if the database points somewhere.
    pub position: Option<usize>,
    pub severity: Severity,
}

/// The command of a statement: its first word, uppercased (`SQL` if it does not
/// start with a word).
#[must_use]
pub fn command_of(sql: &str) -> String {
    let word: String = sql
        .trim_start()
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    if word.is_empty() {
        "SQL".to_owned()
    } else {
        word.to_ascii_uppercase()
    }
}

/// Whether "rows affected" means something for `command`.
#[must_use]
pub fn counts_rows(command: &str) -> bool {
    matches!(
        command,
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "WITH" | "REPLACE"
    )
}

/// Clamps a requested page size to `1..=MAX_PAGE_SIZE`.
#[must_use]
pub fn page_size(requested: usize) -> usize {
    requested.clamp(1, MAX_PAGE_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_text_is_cut_full_text_is_not() {
        let clipped = CellValues::Clipped;
        assert_eq!(clipped.text("abc".into()), "abc");
        let long = "ä".repeat(MAX_CELL_CHARS + 5);
        let cut = clipped.text(long.clone());
        assert_eq!(cut.chars().count(), MAX_CELL_CHARS + 1);
        assert!(cut.ends_with('…'));
        assert_eq!(
            clipped.text("x".repeat(MAX_CELL_CHARS)).len(),
            MAX_CELL_CHARS
        );
        assert_eq!(CellValues::Full.text(long.clone()), long);
        assert_eq!(CellValues::default(), CellValues::Clipped);
    }

    #[test]
    fn hex_formats_and_clips() {
        assert_eq!(CellValues::Clipped.hex(&[0x0a, 0xff]), "\\x0aff");
        assert_eq!(CellValues::Full.hex(&[]), "\\x");
        let big = vec![1u8; MAX_CELL_CHARS];
        let text = CellValues::Clipped.hex(&big);
        assert!(text.ends_with('…'));
        assert_eq!(text.len(), 2 + MAX_CELL_CHARS + '…'.len_utf8());
        let full = CellValues::Full.hex(&big);
        assert_eq!(full.len(), 2 + 2 * MAX_CELL_CHARS);
        assert!(!full.ends_with('…'));
    }

    #[test]
    fn clipped_values_are_recognised() {
        let clipped = CellValues::Clipped;
        let long_text = "a".repeat(MAX_CELL_CHARS + 1);
        assert!(CellValues::is_clipped(&clipped.text(long_text.clone())));
        assert!(CellValues::is_clipped(
            &clipped.hex(&[7u8; MAX_CELL_CHARS / 2 + 1])
        ));
        // Values shown in full are not.
        assert!(!CellValues::is_clipped(&clipped.text("ab…".into())));
        assert!(!CellValues::is_clipped(
            &clipped.text("…".repeat(MAX_CELL_CHARS))
        ));
        assert!(!CellValues::is_clipped(
            &clipped.hex(&[7u8; MAX_CELL_CHARS / 2])
        ));
        assert!(!CellValues::is_clipped(&CellValues::Full.text(long_text)));
        // The hex length without `\x` is text that was not cut.
        let not_hex = format!("{}…", "a".repeat(MAX_CELL_CHARS + 2));
        assert!(!CellValues::is_clipped(&not_hex));
    }

    #[test]
    fn commands() {
        assert_eq!(command_of("  insert into t"), "INSERT");
        assert_eq!(command_of("Create table t"), "CREATE");
        assert_eq!(command_of("(select 1)"), "SQL");
        assert!(counts_rows("UPDATE"));
        assert!(!counts_rows("CREATE"));
    }

    #[test]
    fn page_sizes_are_clamped() {
        assert_eq!(page_size(0), 1);
        assert_eq!(page_size(500), 500);
        assert_eq!(page_size(1_000_000), MAX_PAGE_SIZE);
    }

    #[test]
    fn outcomes_serialize_tagged_camel_case() {
        let done = Outcome::Done {
            command: "INSERT".into(),
            rows_affected: Some(2),
        };
        let json = serde_json::to_value(&done).unwrap();
        assert_eq!(json["type"], "done");
        assert_eq!(json["rowsAffected"], 2);
        let rows = Outcome::Rows {
            columns: vec![ResultColumn {
                name: "a".into(),
                data_type: "int4".into(),
                kind: ColumnKind::Number,
                origin: None,
            }],
            page: Page::new(vec![vec![Some("1".into()), None]], true),
        };
        let json = serde_json::to_value(&rows).unwrap();
        assert_eq!(json["type"], "rows");
        assert!(json["page"].get("rowsDropped").is_none());
        let dropped = Page {
            rows_dropped: Some(3),
            ..Page::new(vec![], false)
        };
        assert_eq!(serde_json::to_value(&dropped).unwrap()["rowsDropped"], 3);
        assert_eq!(json["columns"][0]["dataType"], "int4");
        assert!(json["columns"][0].get("origin").is_none());
        assert_eq!(json["page"]["rows"][0][1], serde_json::Value::Null);
    }

    #[test]
    fn exec_error_from_db_error() {
        let err: ExecError = super::super::DbError("boom".into()).into();
        assert_eq!(err, ExecError::new("boom"));
        assert_eq!(err.to_string(), "boom");
    }
}
