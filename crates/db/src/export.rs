//! Writing result rows as CSV, TSV or JSON Lines, for copying and exporting. One
//! implementation serves both: rows are written in chunks, so an export can stream
//! pages of any size result into a file.

use crate::driver::{Cell, ColumnKind, ResultColumn};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};

/// An output format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Csv,
    /// Tab-separated; pastes into spreadsheets.
    #[default]
    Tsv,
    /// JSON Lines: one compact object per row.
    Json,
}

impl Format {
    /// File extension, without the dot.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Tsv => "tsv",
            Self::Json => "jsonl",
        }
    }
}

/// Column names made unique: a repeated name gets `_2`, `_3`, ...
fn unique_names(columns: &[ResultColumn]) -> Vec<String> {
    let mut taken: std::collections::HashSet<String> =
        columns.iter().map(|c| c.name.clone()).collect();
    let mut seen = std::collections::HashMap::<&str, usize>::new();
    columns
        .iter()
        .map(|c| {
            let count = seen.entry(&c.name).or_insert(0);
            *count += 1;
            if *count == 1 {
                return c.name.clone();
            }
            let mut n = *count;
            loop {
                let candidate = format!("{}_{n}", c.name);
                if taken.insert(candidate.clone()) {
                    return candidate;
                }
                n += 1;
            }
        })
        .collect()
}

/// A CSV/TSV field, quoted (quotes doubled) when needed; NULL is an empty field.
/// CSV quotes fields with the separator, a quote or a line break. TSV (as
/// spreadsheets read it) only needs quoting for tabs, line breaks or a leading
/// quote, so quotes inside values (e.g. JSON) stay as they are.
fn delimited(cell: Option<&str>, separator: char) -> std::borrow::Cow<'_, str> {
    let Some(value) = cell else {
        return "".into();
    };
    let quote = if separator == '\t' {
        value.contains(['\t', '\n', '\r']) || value.starts_with('"')
    } else {
        value.contains([separator, '"', '\n', '\r'])
    };
    if quote {
        format!("\"{}\"", value.replace('"', "\"\"")).into()
    } else {
        value.into()
    }
}

/// A cell as JSON text: numbers keep the database's exact text (e.g. `2.50`),
/// booleans and JSON columns their type, when valid as such; everything else is a
/// string. JSON columns are written compactly (one line).
fn json_value(cell: Option<&str>, kind: ColumnKind) -> String {
    let Some(text) = cell else {
        return "null".to_owned();
    };
    let typed = match kind {
        ColumnKind::Number => text
            .parse::<serde_json::Number>()
            .ok()
            .filter(|_| serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok())
            .map(|_| text.to_owned()),
        ColumnKind::Bool => matches!(text, "true" | "false").then(|| text.to_owned()),
        ColumnKind::Json => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|v| serde_json::to_string(&v).ok()),
        _ => None,
    };
    typed.unwrap_or_else(|| serde_json::Value::String(text.to_owned()).to_string())
}

/// Writes rows in a format to `out`.
pub struct RowWriter<W: Write> {
    out: W,
    format: Format,
    kinds: Vec<ColumnKind>,
    /// JSON object keys (column names, repeated names made unique).
    keys: Vec<String>,
}

impl<W: Write> RowWriter<W> {
    /// Starts writing; with `header`, CSV and TSV begin with the column names
    /// (JSON Lines has none: every object carries its keys).
    ///
    /// # Errors
    ///
    /// Writing the header failed.
    pub fn new(
        mut out: W,
        format: Format,
        columns: &[ResultColumn],
        header: bool,
    ) -> io::Result<Self> {
        let names = || columns.iter().map(|c| Some(c.name.as_str()));
        if header {
            match format {
                Format::Csv => line(&mut out, names(), ',', "\r\n")?,
                Format::Tsv => line(&mut out, names(), '\t', "\n")?,
                Format::Json => {}
            }
        }
        Ok(Self {
            out,
            format,
            kinds: columns.iter().map(|c| c.kind).collect(),
            keys: unique_names(columns),
        })
    }

    /// Writes rows.
    ///
    /// # Errors
    ///
    /// Writing failed.
    pub fn write_rows(&mut self, rows: &[Vec<Cell>]) -> io::Result<()> {
        for row in rows {
            let cells = row.iter().map(Option::as_deref);
            match self.format {
                Format::Csv => line(&mut self.out, cells, ',', "\r\n")?,
                Format::Tsv => line(&mut self.out, cells, '\t', "\n")?,
                Format::Json => {
                    // Built by hand to keep the column order and exact numbers.
                    self.out.write_all(b"{")?;
                    for (i, ((key, kind), cell)) in
                        self.keys.iter().zip(&self.kinds).zip(row).enumerate()
                    {
                        if i > 0 {
                            self.out.write_all(b",")?;
                        }
                        serde_json::to_writer(&mut self.out, key)?;
                        self.out.write_all(b":")?;
                        self.out
                            .write_all(json_value(cell.as_deref(), *kind).as_bytes())?;
                    }
                    self.out.write_all(b"}\n")?;
                }
            }
        }
        Ok(())
    }

    /// Flushes and returns the output.
    ///
    /// # Errors
    ///
    /// Flushing failed.
    pub fn finish(mut self) -> io::Result<W> {
        self.out.flush()?;
        Ok(self.out)
    }
}

fn line<'a, W: Write>(
    out: &mut W,
    fields: impl Iterator<Item = Option<&'a str>>,
    separator: char,
    end: &str,
) -> io::Result<()> {
    for (i, field) in fields.enumerate() {
        if i > 0 {
            write!(out, "{separator}")?;
        }
        out.write_all(delimited(field, separator).as_bytes())?;
    }
    out.write_all(end.as_bytes())
}

/// Formats rows as text (for the clipboard).
#[must_use]
pub fn format_rows(
    format: Format,
    columns: &[ResultColumn],
    rows: &[Vec<Cell>],
    header: bool,
) -> String {
    let write = || -> io::Result<Vec<u8>> {
        let mut writer = RowWriter::new(Vec::new(), format, columns, header)?;
        writer.write_rows(rows)?;
        writer.finish()
    };
    // Writing to memory cannot fail; all formats produce UTF-8.
    write().map_or_else(
        |_| String::new(),
        |bytes| String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, kind: ColumnKind) -> ResultColumn {
        ResultColumn {
            name: name.into(),
            data_type: String::new(),
            kind,
            origin: None,
        }
    }

    fn sample() -> (Vec<ResultColumn>, Vec<Vec<Cell>>) {
        let columns = vec![
            column("id", ColumnKind::Number),
            column("name", ColumnKind::Text),
            column("ok", ColumnKind::Bool),
            column("doc", ColumnKind::Json),
        ];
        let rows = vec![
            vec![
                Some("1".into()),
                Some("plain".into()),
                Some("true".into()),
                Some("{\"a\": [1, 2]}".into()),
            ],
            vec![
                Some("2.50".into()),
                Some("comma, \"quote\"\nnewline\ttab".into()),
                None,
                None,
            ],
        ];
        (columns, rows)
    }

    #[test]
    fn csv_quotes_where_needed() {
        let (columns, rows) = sample();
        assert_eq!(
            format_rows(Format::Csv, &columns, &rows, true),
            "id,name,ok,doc\r\n\
             1,plain,true,\"{\"\"a\"\": [1, 2]}\"\r\n\
             2.50,\"comma, \"\"quote\"\"\nnewline\ttab\",,\r\n"
        );
        assert_eq!(
            format_rows(Format::Csv, &columns, &rows[..1], false),
            "1,plain,true,\"{\"\"a\"\": [1, 2]}\"\r\n"
        );
    }

    #[test]
    fn tsv_separates_with_tabs() {
        let (columns, rows) = sample();
        assert_eq!(
            format_rows(Format::Tsv, &columns, &rows, true),
            "id\tname\tok\tdoc\n\
             1\tplain\ttrue\t{\"a\": [1, 2]}\n\
             2.50\t\"comma, \"\"quote\"\"\nnewline\ttab\"\t\t\n"
        );
    }

    #[test]
    fn json_lines_keep_types_compactly() {
        let (columns, rows) = sample();
        assert_eq!(
            format_rows(Format::Json, &columns, &rows, true),
            "{\"id\":1,\"name\":\"plain\",\"ok\":true,\"doc\":{\"a\":[1,2]}}\n\
             {\"id\":2.50,\"name\":\"comma, \\\"quote\\\"\\nnewline\\ttab\",\"ok\":null,\"doc\":null}\n"
        );
    }

    #[test]
    fn json_falls_back_to_strings() {
        let columns = vec![
            column("n", ColumnKind::Number),
            column("b", ColumnKind::Bool),
            column("j", ColumnKind::Json),
            column("t", ColumnKind::Temporal),
        ];
        let rows = vec![vec![
            Some("NaN".into()),
            Some("t".into()),
            Some("{cut…".into()),
            Some("2026-01-01".into()),
        ]];
        assert_eq!(
            format_rows(Format::Json, &columns, &rows, false),
            "{\"n\":\"NaN\",\"b\":\"t\",\"j\":\"{cut…\",\"t\":\"2026-01-01\"}\n"
        );
    }

    #[test]
    fn json_columns_are_compacted_and_keep_their_key_order() {
        let columns = vec![
            column("doc", ColumnKind::Json),
            column("n", ColumnKind::Number),
        ];
        let rows = vec![vec![
            Some("{\n  \"z\": 1,\n  \"a\": {\"y\": 2, \"b\": 3}\n}".into()),
            Some("1e3".into()),
        ]];
        assert_eq!(
            format_rows(Format::Json, &columns, &rows, false),
            "{\"doc\":{\"z\":1,\"a\":{\"y\":2,\"b\":3}},\"n\":1e3}\n"
        );
        // Not a JSON number (leading zeros, money): a string.
        let rows = vec![vec![Some("[]".into()), Some("007".into())]];
        assert_eq!(
            format_rows(Format::Json, &columns, &rows, false),
            "{\"doc\":[],\"n\":\"007\"}\n"
        );
    }

    #[test]
    fn tsv_quotes_leading_quotes_only() {
        let columns = vec![column("a", ColumnKind::Text), column("b", ColumnKind::Text)];
        let rows = vec![vec![
            Some("\"quoted\" start".into()),
            Some("in \"middle\"".into()),
        ]];
        assert_eq!(
            format_rows(Format::Tsv, &columns, &rows, false),
            "\"\"\"quoted\"\" start\"\tin \"middle\"\n"
        );
    }

    #[test]
    fn json_keys_are_unique_and_ordered() {
        let columns = vec![
            column("a", ColumnKind::Text),
            column("a", ColumnKind::Text),
            column("a_2", ColumnKind::Text),
            column("a", ColumnKind::Text),
        ];
        assert_eq!(unique_names(&columns), ["a", "a_3", "a_2", "a_4"]);
        let rows = vec![vec![
            Some("1".into()),
            Some("2".into()),
            Some("3".into()),
            Some("4".into()),
        ]];
        assert_eq!(
            format_rows(Format::Json, &columns, &rows, false),
            "{\"a\":\"1\",\"a_3\":\"2\",\"a_2\":\"3\",\"a_4\":\"4\"}\n"
        );
    }

    #[test]
    fn streams_in_chunks_and_formats_serialize() {
        let (columns, rows) = sample();
        let mut writer = RowWriter::new(Vec::new(), Format::Tsv, &columns, false).unwrap();
        writer.write_rows(&rows[..1]).unwrap();
        writer.write_rows(&rows[1..]).unwrap();
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(out, format_rows(Format::Tsv, &columns, &rows, false));
        assert_eq!(serde_json::to_value(Format::Json).unwrap(), "json");
        assert_eq!(Format::default(), Format::Tsv);
        assert_eq!(Format::Csv.extension(), "csv");
        assert_eq!(Format::Tsv.extension(), "tsv");
        assert_eq!(Format::Json.extension(), "jsonl");
        assert_eq!(format_rows(Format::Csv, &[], &[], true), "\r\n");
    }
}
