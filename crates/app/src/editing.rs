//! Editing result cells (decision record 0032): whether a result can be
//! written back to its table, and the `UPDATE` statements for edited rows.
//!
//! The webview sends values, never SQL: per edited row its loaded values and
//! the new ones. Rows are matched by their key (primary key, or SQLite's rowid)
//! and by the loaded values of the edited columns, so a row changed by someone
//! else since it was loaded matches nothing (a conflict).

use querymoon_db::driver::{Cell, CellValues, Column, ColumnKind, SourceColumn};
use querymoon_db::split::Dialect;
use querymoon_lsp::reserved::is_reserved;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Why a key column is not editable.
pub const KEY_COLUMN: &str = "Identifies the row (primary key); not edited";
/// Why a binary column is not editable.
pub const BINARY_COLUMN: &str = "Binary values are not edited";
/// Why a value cut for the grid cannot be edited.
pub const CLIPPED: &str =
    "This value was cut for the grid (it is longer than 10 000 characters); it cannot be edited";

/// The table a result's rows are written back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditTarget {
    pub dialect: Dialect,
    pub schema: String,
    pub table: String,
    /// Per result column: its table column.
    pub columns: Vec<String>,
    /// Per result column: how its values are shown (numbers are written unquoted).
    pub kinds: Vec<ColumnKind>,
    /// Per result column: the database's type name, if known (`bpchar`, ...).
    pub types: Vec<String>,
    /// A SQLite `STRICT` table: its `ANY` columns have no affinity.
    pub strict: bool,
    /// The result columns that identify a row, in key order.
    pub key: Vec<usize>,
    /// Per result column: why it cannot be edited (`None`: it can).
    pub locked: Vec<Option<String>>,
}

/// What the result panel learns about editing a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum Editability {
    /// Cells can be edited; `locked` says per column why one cannot (`None`: it can).
    Editable {
        table: String,
        locked: Vec<Option<String>>,
    },
    /// Nothing can be edited, for this reason.
    ReadOnly { reason: String },
}

impl Editability {
    #[must_use]
    pub fn of(target: &Result<EditTarget, String>) -> Self {
        match target {
            Ok(target) => Self::Editable {
                table: target.qualified_name(),
                locked: target.locked.clone(),
            },
            Err(reason) => Self::ReadOnly {
                reason: reason.clone(),
            },
        }
    }
}

/// One edited row, as the webview sends it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct RowEdit {
    /// Its position in the loaded rows (to point at it when it conflicts).
    pub row: usize,
    /// The row as loaded.
    pub original: Vec<Cell>,
    pub changes: Vec<CellChange>,
}

/// A new value for a cell.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CellChange {
    /// The result column.
    pub column: usize,
    /// The new value (`None`: SQL `NULL`).
    pub value: Cell,
}

/// The statement that saves one edited row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowUpdate {
    pub row: usize,
    pub sql: String,
}

/// The one table all result columns come from.
///
/// # Errors
///
/// A column is computed, or the columns come from several tables; the message
/// says which, for users.
pub fn single_table(
    names: &[String],
    sources: &[Option<SourceColumn>],
) -> Result<(String, String), String> {
    let mut table: Option<(&str, &str)> = None;
    for (name, source) in names.iter().zip(sources) {
        let Some(source) = source else {
            return Err(format!(
                "Column {name} is not a table column (computed); only results whose columns all \
                 come from one table can be edited"
            ));
        };
        match table {
            None => table = Some((&source.schema, &source.table)),
            Some((schema, name)) if schema == source.schema && name == source.table => {}
            Some((_, first)) => {
                return Err(format!(
                    "The columns come from several tables ({first}, {}); only results of one \
                     table can be edited",
                    source.table
                ));
            }
        }
    }
    table
        .map(|(schema, name)| (schema.to_owned(), name.to_owned()))
        .ok_or_else(|| "The result has no columns".to_owned())
}

/// How the result's columns map onto their table, given the table's columns.
///
/// # Errors
///
/// The table is gone, has no primary key (or SQLite rowid in the result), or
/// the result does not contain all of it.
pub fn target(
    dialect: Dialect,
    (schema, table): (String, String),
    sources: &[Option<SourceColumn>],
    kinds: &[ColumnKind],
    table_columns: &[Column],
) -> Result<EditTarget, String> {
    let columns: Vec<String> = sources
        .iter()
        .map(|s| s.as_ref().map_or_else(String::new, |s| s.column.clone()))
        .collect();
    if table_columns.is_empty() {
        return Err(format!("Table {table} was not found"));
    }
    let position = |name: &str| columns.iter().position(|c| c == name);
    let primary: Vec<&str> = table_columns
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| c.name.as_str())
        .collect();
    let key: Vec<usize> = if primary.is_empty() {
        // A SQLite table without primary key: its rowid identifies rows.
        match (dialect, position("rowid")) {
            (Dialect::Sqlite, Some(rowid)) => vec![rowid],
            (Dialect::Sqlite, None) => {
                return Err(format!(
                    "Table {table} has no primary key; select its rowid to edit it"
                ));
            }
            _ => return Err(format!("{table} has no primary key (views are not edited)")),
        }
    } else {
        let missing: Vec<&str> = primary
            .iter()
            .copied()
            .filter(|name| position(name).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "The result does not contain the primary key of {table} ({}); select it to edit rows",
                missing.join(", ")
            ));
        }
        primary.iter().filter_map(|name| position(name)).collect()
    };
    let locked = columns
        .iter()
        .enumerate()
        .map(|(i, column)| {
            if key.iter().any(|&k| columns[k] == *column) {
                Some(KEY_COLUMN.to_owned())
            } else if kinds.get(i) == Some(&ColumnKind::Binary) {
                Some(BINARY_COLUMN.to_owned())
            } else {
                None
            }
        })
        .collect();
    Ok(EditTarget {
        dialect,
        schema,
        table,
        columns,
        kinds: kinds.to_vec(),
        types: Vec::new(),
        strict: false,
        key,
        locked,
    })
}

/// Why rows of a statement's result cannot be told apart, if they cannot: it
/// combines queries, or reads a table more than once (a self-join, or the
/// table again in a subquery), so a column's origin does not say which of the
/// table's rows a value came from. Checked on the statement's words; when in
/// doubt the result stays read-only.
///
/// # Errors
///
/// The reason, for users.
pub fn reads_rows_once(sql: &str, dialect: Dialect) -> Result<(), String> {
    let reads = querymoon_lsp::analysis::tolerant::reads(sql, dialect);
    if reads.compound {
        return Err("Results combined with UNION, INTERSECT or EXCEPT are not edited".to_owned());
    }
    for (i, table) in reads.tables.iter().enumerate() {
        if reads.tables[..i]
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(&table.name))
        {
            return Err(format!(
                "{} is read more than once in this statement (a self-join, or again in a \
                 subquery), so its rows cannot be told apart; the result is not edited",
                table.name
            ));
        }
    }
    Ok(())
}

/// Whether a value was cut for the grid (see [`CellValues::is_clipped`]).
#[must_use]
pub fn clipped(cell: &Cell) -> bool {
    cell.as_deref().is_some_and(CellValues::is_clipped)
}

/// A plain number that can be written as a SQL literal as it is:
/// `-?digits(.digits)?(e[+-]?digits)?`.
fn is_number(text: &str) -> bool {
    fn digits(s: &str) -> usize {
        s.bytes().take_while(u8::is_ascii_digit).count()
    }
    let rest = text.strip_prefix('-').unwrap_or(text);
    let whole = digits(rest);
    if whole == 0 {
        return false;
    }
    let mut rest = &rest[whole..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let n = digits(fraction);
        if n == 0 {
            return false;
        }
        rest = &fraction[n..];
    }
    if let Some(exponent) = rest.strip_prefix(['e', 'E']) {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        let n = digits(exponent);
        return n > 0 && n == exponent.len();
    }
    rest.is_empty()
}

/// An identifier, quoted when it is no plain name of the dialect.
#[must_use]
pub fn identifier(name: &str, dialect: Dialect) -> String {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic());
    let plain = starts
        && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        // PostgreSQL folds plain names to lower case.
        && (dialect != Dialect::Postgres || !name.chars().any(|c| c.is_ascii_uppercase()))
        && !is_reserved(name, dialect);
    if plain {
        return name.to_owned();
    }
    match dialect {
        Dialect::Mysql => format!("`{}`", name.replace('`', "``")),
        Dialect::Postgres | Dialect::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// A string literal that keeps `text` as it is in every server setting.
#[must_use]
pub fn string_literal(text: &str, dialect: Dialect) -> String {
    let doubled = text.replace('\'', "''");
    match dialect {
        // Backslashes are plain in standard strings, but not when
        // `standard_conforming_strings` is off; escape strings work either way.
        Dialect::Postgres if text.contains('\\') => {
            format!("E'{}'", doubled.replace('\\', "\\\\"))
        }
        // MySQL treats backslashes as escapes unless NO_BACKSLASH_ESCAPES is set:
        // hex is the same in both. With an introducer it is coercible like a
        // quoted string, so it takes the collation of what it is compared with
        // (`convert(... using utf8mb4)` would clash with the connection's).
        Dialect::Mysql if text.contains(['\\', '\0']) => {
            use std::fmt::Write as _;
            let mut hex = String::with_capacity(text.len() * 2 + 12);
            hex.push_str("_utf8mb4 X'");
            for b in text.bytes() {
                let _ = write!(hex, "{b:02x}");
            }
            hex.push('\'');
            hex
        }
        _ => format!("'{doubled}'"),
    }
}

/// A binary value, given as the grid shows it (`\x0aff`, see
/// `CellValues::hex`), as a literal of the dialect; `None` when the text is
/// no such value (no `\x`, an odd number of digits, a non-hex digit).
fn binary_literal(text: &str, dialect: Dialect) -> Option<String> {
    let digits = text.strip_prefix("\\x")?;
    if digits.len() % 2 != 0 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(match dialect {
        Dialect::Sqlite | Dialect::Mysql => format!("X'{digits}'"),
        // A `bytea` in its hex input format, as an escape string so that the
        // backslash is kept whatever `standard_conforming_strings` is.
        Dialect::Postgres => format!("{}::bytea", string_literal(text, dialect)),
    })
}

/// A value as SQL: `null`, a number as it is (number columns), else a string.
fn value(cell: &Cell, kind: ColumnKind, dialect: Dialect) -> String {
    match cell {
        None => "null".to_owned(),
        Some(text) if kind == ColumnKind::Number && is_number(text) => text.clone(),
        Some(text) => string_literal(text, dialect),
    }
}

/// Whether `text` is how the grid shows a number SQLite stores (an integer,
/// or a real as Rust prints it; see `sqlite_exec::cell`), so a value shown
/// like this may be stored as a number or as text.
fn shown_as_number(text: &str) -> bool {
    text.parse::<i64>().is_ok_and(|i| i.to_string() == text)
        || text
            .parse::<f64>()
            .is_ok_and(|f| f.is_finite() && format!("{f:?}") == text)
}

impl EditTarget {
    /// The same with the result columns' type names.
    #[must_use]
    pub fn with_types(mut self, types: Vec<String>) -> Self {
        self.types = types;
        self
    }

    /// The same for a SQLite `STRICT` table (or not).
    #[must_use]
    pub fn with_strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// The table as written in statements (SQLite's `main` left out).
    #[must_use]
    pub fn qualified_name(&self) -> String {
        let table = identifier(&self.table, self.dialect);
        if self.dialect == Dialect::Sqlite && self.schema == "main" {
            table
        } else {
            format!("{}.{table}", identifier(&self.schema, self.dialect))
        }
    }

    fn column(&self, index: usize) -> String {
        identifier(&self.columns[index], self.dialect)
    }

    fn kind(&self, index: usize) -> ColumnKind {
        self.kinds.get(index).copied().unwrap_or(ColumnKind::Text)
    }

    /// A SQLite column without affinity (no declared type, or `ANY` in a
    /// `STRICT` table; elsewhere `ANY` has `NUMERIC` affinity): each row's
    /// value keeps its own type (`5 = '5'` is false), whatever the column's
    /// kind (taken from its first value or the declared type) says.
    fn untyped(&self, index: usize) -> bool {
        self.dialect == Dialect::Sqlite
            && self
                .types
                .get(index)
                .is_some_and(|t| t.is_empty() || (self.strict && t == "any"))
    }

    /// The condition that an untyped column holds the value the grid shows
    /// as `text`: one shown like a number may be stored as one or as text.
    fn untyped_equals(&self, index: usize, text: &str) -> String {
        let column = self.column(index);
        let literal = string_literal(text, self.dialect);
        if shown_as_number(text) {
            format!("{column} in ({text}, {literal})")
        } else {
            format!("{column} = {literal}")
        }
    }

    /// The new value of a column as SQL. In an untyped column it keeps the
    /// row's own type: text stays text, a number written as a number stays
    /// one; a row loaded as `NULL` has no type of its own and takes the
    /// column's kind.
    fn new_value(&self, index: usize, loaded: &Cell, cell: &Cell) -> String {
        let kind = self.kind(index);
        match (cell, loaded) {
            (Some(text), Some(old)) if self.untyped(index) && is_number(text) => {
                let literal = string_literal(text, self.dialect);
                if shown_as_number(old) {
                    format!(
                        "case typeof({}) when 'text' then {literal} else {text} end",
                        self.column(index)
                    )
                } else {
                    literal
                }
            }
            _ => value(cell, kind, self.dialect),
        }
    }

    /// The condition that a column still has the value it was loaded with,
    /// compared as the grid shows it (as text: also types without equality,
    /// like PostgreSQL's `json`, and floats).
    fn unchanged(&self, index: usize, loaded: &Cell) -> String {
        let column = self.column(index);
        let Some(text) = loaded else {
            return format!("{column} is null");
        };
        match self.dialect {
            // `char(n)` as text loses its padding, which the grid shows; its own
            // equality ignores the padding.
            Dialect::Postgres if self.types.get(index).is_some_and(|t| t == "bpchar") => {
                format!("{column} = {}", string_literal(text, self.dialect))
            }
            Dialect::Postgres => {
                format!("{column}::text = {}", string_literal(text, self.dialect))
            }
            Dialect::Mysql => format!(
                "cast({column} as char) = {}",
                string_literal(text, self.dialect)
            ),
            Dialect::Sqlite if self.untyped(index) => self.untyped_equals(index, text),
            Dialect::Sqlite => format!(
                "{column} = {}",
                value(loaded, self.kind(index), self.dialect)
            ),
        }
    }

    /// The statement that saves one row's changes; `None` when none changes a
    /// value.
    ///
    /// # Errors
    ///
    /// The edit does not fit the result (unknown or locked column, the row's
    /// key or an edited value was cut), or a column got two different values.
    pub fn update(&self, edit: &RowEdit) -> Result<Option<RowUpdate>, String> {
        let row = edit.row + 1;
        if edit.original.len() != self.columns.len() {
            return Err(format!("Row {row} does not match the result's columns"));
        }
        // By table column: a column shown twice is set once.
        let mut sets: BTreeMap<&str, (usize, &Cell)> = BTreeMap::new();
        let mut checks: Vec<usize> = Vec::new();
        for change in &edit.changes {
            let index = change.column;
            let Some(name) = self.columns.get(index) else {
                return Err(format!("Row {row}: no column {index} in the result"));
            };
            if let Some(reason) = &self.locked[index] {
                return Err(format!("Column {name}: {reason}"));
            }
            let loaded = &edit.original[index];
            if *loaded == change.value {
                continue;
            }
            if clipped(loaded) {
                return Err(format!("Row {row}, column {name}: {CLIPPED}"));
            }
            match sets.get(name.as_str()) {
                Some((_, value)) if **value != change.value => {
                    return Err(format!(
                        "Row {row}: column {name} was given two different values"
                    ));
                }
                Some(_) => {}
                None => {
                    sets.insert(name, (index, &change.value));
                    checks.push(index);
                }
            }
        }
        if sets.is_empty() {
            return Ok(None);
        }
        let mut conditions = Vec::with_capacity(self.key.len() + checks.len());
        for &index in &self.key {
            let loaded = &edit.original[index];
            if loaded.is_none() || clipped(loaded) {
                return Err(format!(
                    "Row {row} cannot be identified: its key {} is {}",
                    self.columns[index],
                    if loaded.is_none() { "NULL" } else { "cut" }
                ));
            }
            let literal = match (self.kind(index), loaded) {
                (ColumnKind::Binary, Some(text)) => {
                    binary_literal(text, self.dialect).ok_or_else(|| {
                        format!(
                            "Row {row} cannot be identified: its key {} is no binary value \
                             (expected \\x and hex digits)",
                            self.columns[index]
                        )
                    })?
                }
                (_, Some(text)) if self.untyped(index) => {
                    conditions.push(self.untyped_equals(index, text));
                    continue;
                }
                _ => value(loaded, self.kind(index), self.dialect),
            };
            conditions.push(format!("{} = {literal}", self.column(index)));
        }
        for index in checks {
            conditions.push(self.unchanged(index, &edit.original[index]));
        }
        let assignments: Vec<String> = sets
            .values()
            .map(|&(index, cell)| {
                format!(
                    "{} = {}",
                    self.column(index),
                    self.new_value(index, &edit.original[index], cell)
                )
            })
            .collect();
        Ok(Some(RowUpdate {
            row: edit.row,
            sql: format!(
                "update {}\nset {}\nwhere {}",
                self.qualified_name(),
                assignments.join(", "),
                conditions.join(" and ")
            ),
        }))
    }

    /// The statements that save the edited rows, in row order; rows whose
    /// values did not change are left out.
    ///
    /// # Errors
    ///
    /// See [`update`](Self::update); a row edited twice.
    pub fn updates(&self, edits: &[RowEdit]) -> Result<Vec<RowUpdate>, String> {
        let mut edits: Vec<&RowEdit> = edits.iter().collect();
        edits.sort_by_key(|e| e.row);
        if let Some(pair) = edits.windows(2).find(|w| w[0].row == w[1].row) {
            return Err(format!("Row {} was sent twice", pair[0].row + 1));
        }
        let mut updates = Vec::with_capacity(edits.len());
        for edit in edits {
            updates.extend(self.update(edit)?);
        }
        Ok(updates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_db::driver::MAX_CELL_CHARS;

    #[allow(clippy::unnecessary_wraps)] // Sources are optional where they are used.
    fn source(table: &str, column: &str) -> Option<SourceColumn> {
        Some(SourceColumn {
            schema: "public".into(),
            table: table.into(),
            column: column.into(),
        })
    }

    fn column(name: &str, primary_key: bool) -> Column {
        Column {
            name: name.into(),
            data_type: String::new(),
            nullable: true,
            primary_key,
            foreign_key: false,
        }
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|&n| n.to_owned()).collect()
    }

    fn users(dialect: Dialect) -> EditTarget {
        let sources = [
            source("users", "id"),
            source("users", "name"),
            source("users", "Note"),
            source("users", "avatar"),
        ];
        target(
            dialect,
            ("public".into(), "users".into()),
            &sources,
            &[
                ColumnKind::Number,
                ColumnKind::Text,
                ColumnKind::Number,
                ColumnKind::Binary,
            ],
            &[
                column("id", true),
                column("name", false),
                column("Note", false),
                column("avatar", false),
            ],
        )
        .unwrap()
    }

    fn row(cells: &[Option<&str>]) -> Vec<Cell> {
        cells.iter().map(|c| c.map(str::to_owned)).collect()
    }

    fn edit(row: usize, original: &[Option<&str>], changes: &[(usize, Option<&str>)]) -> RowEdit {
        RowEdit {
            row,
            original: self::row(original),
            changes: changes
                .iter()
                .map(|&(column, value)| CellChange {
                    column,
                    value: value.map(str::to_owned),
                })
                .collect(),
        }
    }

    #[test]
    fn one_table_or_why_not() {
        let cols = names(&["id", "name"]);
        assert_eq!(
            single_table(&cols, &[source("users", "id"), source("users", "name")]),
            Ok(("public".into(), "users".into()))
        );
        let err = single_table(&cols, &[source("users", "id"), None]).unwrap_err();
        assert!(
            err.starts_with("Column name is not a table column"),
            "{err}"
        );
        let err =
            single_table(&cols, &[source("users", "id"), source("orders", "id")]).unwrap_err();
        assert!(err.contains("several tables (users, orders)"), "{err}");
        assert!(single_table(&[], &[]).is_err());
    }

    #[test]
    fn needs_the_whole_primary_key() {
        let key = |sources: &[Option<SourceColumn>], dialect| {
            target(
                dialect,
                ("public".into(), "t".into()),
                sources,
                &[ColumnKind::Number; 3],
                &[column("a", true), column("b", true), column("c", false)],
            )
        };
        let full = key(
            &[source("t", "c"), source("t", "b"), source("t", "a")],
            Dialect::Postgres,
        )
        .unwrap();
        assert_eq!(full.key, [2, 1]);
        assert_eq!(full.locked[0], None);
        assert_eq!(full.locked[1].as_deref(), Some(KEY_COLUMN));
        let err = key(&[source("t", "a"), source("t", "c")], Dialect::Postgres).unwrap_err();
        assert!(err.contains("primary key of t (b)"), "{err}");
        let err = target(
            Dialect::Postgres,
            ("public".into(), "v".into()),
            &[source("v", "a")],
            &[ColumnKind::Text],
            &[column("a", false)],
        )
        .unwrap_err();
        assert!(err.contains("no primary key"), "{err}");
        let err = target(
            Dialect::Mysql,
            ("db".into(), "gone".into()),
            &[source("gone", "a")],
            &[ColumnKind::Text],
            &[],
        )
        .unwrap_err();
        assert_eq!(err, "Table gone was not found");
    }

    #[test]
    fn sqlite_rowid_identifies_rows_without_primary_key() {
        let sources = [source("t", "rowid"), source("t", "a")];
        let kinds = [ColumnKind::Number, ColumnKind::Text];
        let target = |sources: &[Option<SourceColumn>]| {
            target(
                Dialect::Sqlite,
                ("main".into(), "t".into()),
                sources,
                &kinds,
                &[column("a", false)],
            )
        };
        let t = target(&sources).unwrap();
        assert_eq!(t.key, [0]);
        assert_eq!(t.qualified_name(), "t");
        let sql = t
            .update(&edit(0, &[Some("7"), Some("x")], &[(1, Some("y"))]))
            .unwrap()
            .unwrap()
            .sql;
        assert_eq!(sql, "update t\nset a = 'y'\nwhere rowid = 7 and a = 'x'");
        let err = target(&sources[1..]).unwrap_err();
        assert!(err.contains("select its rowid"), "{err}");
    }

    #[test]
    fn updates_per_dialect() {
        let original = [Some("5"), Some("O'Brien"), None, Some("\\x00")];
        let change = edit(4, &original, &[(1, Some("a\\b")), (2, Some("1.5e3"))]);
        let pg = users(Dialect::Postgres).update(&change).unwrap().unwrap();
        assert_eq!(pg.row, 4);
        assert_eq!(
            pg.sql,
            "update public.users\nset \"Note\" = 1.5e3, name = E'a\\\\b'\n\
             where id = 5 and name::text = 'O''Brien' and \"Note\" is null"
        );
        let my = users(Dialect::Mysql).update(&change).unwrap().unwrap();
        assert_eq!(
            my.sql,
            "update public.users\nset Note = 1.5e3, name = _utf8mb4 X'615c62'\n\
             where id = 5 and cast(name as char) = 'O''Brien' and Note is null"
        );
        let lite = users(Dialect::Sqlite).update(&change).unwrap().unwrap();
        assert_eq!(
            lite.sql,
            "update public.users\nset Note = 1.5e3, name = 'a\\b'\n\
             where id = 5 and name = 'O''Brien' and Note is null"
        );
    }

    #[test]
    fn untyped_sqlite_columns_use_each_rows_own_type() {
        // `name` and `Note` without declared type; `id` declared.
        let t = users(Dialect::Sqlite).with_types(names(&["integer", "", "", "blob"]));
        let sql = |original: &[Option<&str>], changes: &[(usize, Option<&str>)]| {
            t.update(&edit(0, original, changes)).unwrap().unwrap().sql
        };
        // Shown as a number: stored as one or as text; the new number keeps
        // whichever it is.
        assert_eq!(
            sql(
                &[Some("5"), Some("1.5"), Some("-3"), None],
                &[(1, Some("2.5")), (2, Some("x"))]
            ),
            "update public.users\nset Note = 'x', \
             name = case typeof(name) when 'text' then '2.5' else 2.5 end\n\
             where id = 5 and name in (1.5, '1.5') and Note in (-3, '-3')"
        );
        // Not shown like a number (`007`, `1e3`): text, and a number written
        // over it stays text. The column's kind (here a number) does not count.
        assert_eq!(
            sql(
                &[Some("5"), Some("007"), Some("1e3"), None],
                &[(1, Some("8")), (2, Some("9"))]
            ),
            "update public.users\nset Note = '9', name = '8'\n\
             where id = 5 and name = '007' and Note = '1e3'"
        );
        // `NULL` has no type of its own: the column's kind decides.
        assert_eq!(
            sql(
                &[Some("5"), None, None, None],
                &[(1, Some("8")), (2, Some("9"))]
            ),
            "update public.users\nset Note = 9, name = '8'\n\
             where id = 5 and name is null and Note is null"
        );
        // `ANY` has no affinity only in a `STRICT` table.
        let any = users(Dialect::Sqlite).with_types(names(&["integer", "any", "any", "blob"]));
        let change = edit(0, &[Some("5"), Some("1"), None, None], &[(1, Some("2"))]);
        assert_eq!(
            any.update(&change).unwrap().unwrap().sql,
            "update public.users\nset name = '2'\nwhere id = 5 and name = '1'"
        );
        assert_eq!(
            any.with_strict(true).update(&change).unwrap().unwrap().sql,
            "update public.users\nset name = case typeof(name) when 'text' then '2' else 2 end\n\
             where id = 5 and name in (1, '1')"
        );
        // An untyped key matches either type too.
        let keyed = users(Dialect::Sqlite).with_types(names(&["", "text", "", ""]));
        let sql = keyed
            .update(&edit(0, &[Some("5"), Some("a"), None, None], &[(1, None)]))
            .unwrap()
            .unwrap()
            .sql;
        assert_eq!(
            sql,
            "update public.users\nset name = null\nwhere id in (5, '5') and name = 'a'"
        );
        assert!(shown_as_number("-12") && shown_as_number("2.5") && shown_as_number("1e20"));
        assert!(!shown_as_number("1.50") && !shown_as_number("+1") && !shown_as_number("inf"));
    }

    #[test]
    fn null_and_unchanged_values() {
        let t = users(Dialect::Postgres);
        let original = [Some("5"), Some("x"), Some("12"), None];
        // Setting a value to what it was is no change.
        assert_eq!(t.update(&edit(0, &original, &[(1, Some("x"))])), Ok(None));
        let sql = t
            .update(&edit(0, &original, &[(1, None), (2, Some("abc"))]))
            .unwrap()
            .unwrap()
            .sql;
        // Not a number: quoted, so the database reports the type error.
        assert_eq!(
            sql,
            "update public.users\nset \"Note\" = 'abc', name = null\n\
             where id = 5 and name::text = 'x' and \"Note\"::text = '12'"
        );
    }

    #[test]
    fn refuses_edits_that_do_not_fit() {
        let t = users(Dialect::Postgres);
        let original = [Some("5"), Some("x"), None, None];
        let long = format!("{}…", "a".repeat(MAX_CELL_CHARS));
        assert!(clipped(&Some(long.clone())));
        assert!(!clipped(&Some("…".into())));
        let cases = [
            (edit(0, &original[..2], &[(1, Some("y"))]), "does not match"),
            (edit(0, &original, &[(9, Some("y"))]), "no column 9"),
            (edit(0, &original, &[(0, Some("6"))]), "primary key"),
            (edit(0, &original, &[(3, Some("y"))]), "Binary"),
            (
                edit(0, &[None, Some("x"), None, None], &[(1, Some("y"))]),
                "key id is NULL",
            ),
            (
                edit(0, &[Some(&long), Some("x"), None, None], &[(1, Some("y"))]),
                "key id is cut",
            ),
            (
                edit(0, &[Some("5"), Some(&long), None, None], &[(1, Some("y"))]),
                "cut for the grid",
            ),
        ];
        for (edit, expected) in cases {
            let err = t.update(&edit).unwrap_err();
            assert!(err.contains(expected), "{err}");
        }
    }

    fn blob_keyed(dialect: Dialect) -> EditTarget {
        target(
            dialect,
            ("main".into(), "t".into()),
            &[source("t", "k"), source("t", "a")],
            &[ColumnKind::Binary, ColumnKind::Text],
            &[column("k", true), column("a", false)],
        )
        .unwrap()
    }

    #[test]
    fn binary_keys_compare_as_bytes() {
        let change = edit(0, &[Some("\\x01aF"), Some("x")], &[(1, Some("y"))]);
        let sql = |dialect| blob_keyed(dialect).update(&change).unwrap().unwrap().sql;
        assert_eq!(
            sql(Dialect::Sqlite),
            "update t\nset a = 'y'\nwhere k = X'01aF' and a = 'x'"
        );
        assert_eq!(
            sql(Dialect::Mysql),
            "update main.t\nset a = 'y'\nwhere k = X'01aF' and cast(a as char) = 'x'"
        );
        assert_eq!(
            sql(Dialect::Postgres),
            "update main.t\nset a = 'y'\nwhere k = E'\\\\x01aF'::bytea and a::text = 'x'"
        );
        // An empty value is a value too.
        let empty = edit(0, &[Some("\\x"), Some("x")], &[(1, Some("y"))]);
        let sql = blob_keyed(Dialect::Sqlite)
            .update(&empty)
            .unwrap()
            .unwrap()
            .sql;
        assert!(sql.contains("where k = X''"), "{sql}");
    }

    #[test]
    fn binary_keys_that_are_no_bytes_are_refused() {
        // As the drivers cut a binary value.
        let long = CellValues::Clipped.hex(&[0u8; MAX_CELL_CHARS / 2 + 1]);
        assert!(clipped(&Some(long.clone())));
        for dialect in [Dialect::Sqlite, Dialect::Mysql, Dialect::Postgres] {
            let t = blob_keyed(dialect);
            for (key, expected) in [
                ("\\x012", "no binary value"),
                ("\\x0g", "no binary value"),
                ("0102", "no binary value"),
                ("\\x01'; drop table t; --", "no binary value"),
                ("\\xé1", "no binary value"),
                (long.as_str(), "key k is cut"),
            ] {
                let err = t
                    .update(&edit(0, &[Some(key), Some("x")], &[(1, Some("y"))]))
                    .unwrap_err();
                assert!(err.contains(expected), "{key}: {err}");
            }
        }
    }

    #[test]
    fn a_column_shown_twice_is_set_once() {
        let t = target(
            Dialect::Postgres,
            ("public".into(), "t".into()),
            &[source("t", "id"), source("t", "a"), source("t", "a")],
            &[ColumnKind::Number, ColumnKind::Text, ColumnKind::Text],
            &[column("id", true), column("a", false)],
        )
        .unwrap();
        let original = [Some("1"), Some("x"), Some("x")];
        let sql = t
            .update(&edit(0, &original, &[(1, Some("y")), (2, Some("y"))]))
            .unwrap()
            .unwrap()
            .sql;
        assert_eq!(
            sql,
            "update public.t\nset a = 'y'\nwhere id = 1 and a::text = 'x'"
        );
        let err = t
            .update(&edit(0, &original, &[(1, Some("y")), (2, Some("z"))]))
            .unwrap_err();
        assert!(err.contains("two different values"), "{err}");
    }

    #[test]
    fn updates_in_row_order() {
        let t = users(Dialect::Sqlite);
        let a = edit(3, &[Some("1"), Some("x"), None, None], &[(1, Some("y"))]);
        let b = edit(1, &[Some("2"), Some("x"), None, None], &[(1, Some("x"))]);
        let c = edit(0, &[Some("3"), Some("x"), None, None], &[(2, Some("4"))]);
        let updates = t.updates(&[a.clone(), b, c]).unwrap();
        assert_eq!(updates.iter().map(|u| u.row).collect::<Vec<_>>(), [0, 3]);
        let err = t.updates(&[a.clone(), a]).unwrap_err();
        assert_eq!(err, "Row 4 was sent twice");
    }

    #[test]
    fn identifiers_and_literals() {
        assert_eq!(identifier("users", Dialect::Postgres), "users");
        assert_eq!(identifier("Users", Dialect::Postgres), "\"Users\"");
        assert_eq!(identifier("Users", Dialect::Mysql), "Users");
        assert_eq!(identifier("user", Dialect::Postgres), "\"user\"");
        assert_eq!(identifier("order", Dialect::Mysql), "`order`");
        assert_eq!(identifier("a`b", Dialect::Mysql), "`a``b`");
        assert_eq!(identifier("a\"b", Dialect::Sqlite), "\"a\"\"b\"");
        assert_eq!(identifier("1a", Dialect::Sqlite), "\"1a\"");
        assert_eq!(identifier("", Dialect::Sqlite), "\"\"");
        assert_eq!(string_literal("it's", Dialect::Postgres), "'it''s'");
        assert_eq!(string_literal("a\0", Dialect::Mysql), "_utf8mb4 X'6100'");
        for number in ["0", "-12", "1.5", "2e10", "1.5E-3", "3e+2"] {
            assert!(is_number(number), "{number}");
        }
        for text in [
            "", "-", "1.", ".5", "1e", "1e+", "0x10", "1 ", "1;drop", "inf", "+1",
        ] {
            assert!(!is_number(text), "{text}");
        }
    }

    #[test]
    fn char_columns_compare_with_their_padding() {
        let t = users(Dialect::Postgres).with_types(vec![
            "int4".into(),
            "bpchar".into(),
            "int4".into(),
            "bytea".into(),
        ]);
        let sql = t
            .update(&edit(
                0,
                &[Some("5"), Some("ab   "), None, None],
                &[(1, Some("cd"))],
            ))
            .unwrap()
            .unwrap()
            .sql;
        assert!(sql.ends_with("where id = 5 and name = 'ab   '"), "{sql}");
    }

    #[test]
    fn rows_must_be_read_once() {
        assert_eq!(
            reads_rows_once("select id, name, name from t", Dialect::Postgres),
            Ok(())
        );
        let err = reads_rows_once(
            "select e.id, m.name from emp e join emp m on m.id = e.boss",
            Dialect::Postgres,
        )
        .unwrap_err();
        assert!(err.starts_with("emp is read more than once"), "{err}");
        assert!(
            reads_rows_once(
                "select * from T where id in (select id from t)",
                Dialect::Sqlite
            )
            .is_err()
        );
        let err = reads_rows_once(
            "select * from orders o join (select * from orders) x on x.id = o.parent_id",
            Dialect::Postgres,
        )
        .unwrap_err();
        assert!(err.starts_with("orders is read more than once"), "{err}");
        assert_eq!(
            reads_rows_once(
                "select o.* from orders o join (select * from customers) c on c.id = o.customer_id",
                Dialect::Postgres
            ),
            Ok(())
        );
        let err = reads_rows_once(
            "select id from a union all select id from b",
            Dialect::Sqlite,
        )
        .unwrap_err();
        assert!(err.contains("UNION"), "{err}");
        assert_eq!(
            reads_rows_once("select t.* from t join u on u.t_id = t.id", Dialect::Mysql),
            Ok(())
        );
        // A derived table's alias is no second read, even when it is named like a
        // table the statement reads.
        assert_eq!(
            reads_rows_once(
                "select * from (select * from orders where status = 'open') orders",
                Dialect::Postgres
            ),
            Ok(())
        );
        assert_eq!(
            reads_rows_once(
                "select c.* from customers c join (select customer_id, count(*) n from orders \
                 group by 1) orders on orders.customer_id = c.id",
                Dialect::Postgres
            ),
            Ok(())
        );
    }

    #[test]
    fn editability_for_the_panel() {
        let json = serde_json::to_value(Editability::of(&Ok(users(Dialect::Postgres)))).unwrap();
        assert_eq!(json["type"], "editable");
        assert_eq!(json["table"], "public.users");
        assert_eq!(json["locked"][0], KEY_COLUMN);
        assert_eq!(json["locked"][1], serde_json::Value::Null);
        let json = serde_json::to_value(Editability::of(&Err("no".into()))).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "type": "readOnly", "reason": "no" })
        );
    }
}
