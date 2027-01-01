//! `UPDATE` and `DELETE` statements without `WHERE` (decision record 0056): found
//! before a run starts, and confirmed by the user with the
//! `querymoon/confirmRun` request, which the client shows as a prompt.

use crate::execute::PlannedStatement;
use querymoon_db::split::{Dialect, unfiltered_writes};
use serde::{Deserialize, Serialize};
use tower_lsp_server::ls_types::request::Request;

/// Longest SQL shown per statement, in characters.
const MAX_SHOWN: usize = 200;

/// An `UPDATE` or `DELETE` without `WHERE`, as the prompt lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnfilteredWrite {
    /// Its line in the document, starting at 1.
    pub line: usize,
    /// Its text from that word on, on one line, cut when it is long.
    pub sql: String,
}

/// Parameters of the `querymoon/confirmRun` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmRunParams {
    /// The connection's name for users.
    pub connection: String,
    pub statements: Vec<UnfilteredWrite>,
}

/// The user's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmRunAnswer {
    pub run: bool,
    /// Do not ask again on this connection until its session ends.
    pub remember: bool,
}

/// The `querymoon/confirmRun` request from the server to the client.
pub enum ConfirmRun {}

impl Request for ConfirmRun {
    type Params = ConfirmRunParams;
    type Result = ConfirmRunAnswer;
    const METHOD: &'static str = "querymoon/confirmRun";
}

/// The unfiltered writes among the statements planned from `text`.
#[must_use]
pub fn find(text: &str, planned: &[PlannedStatement], dialect: Dialect) -> Vec<UnfilteredWrite> {
    planned
        .iter()
        .flat_map(|statement| {
            unfiltered_writes(&statement.sql, dialect)
                .into_iter()
                .map(|at| UnfilteredWrite {
                    line: text[..statement.start + at].matches('\n').count() + 1,
                    sql: one_line(&statement.sql[at..]),
                })
        })
        .collect()
}

fn one_line(sql: &str) -> String {
    let line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_SHOWN) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Why a run is refused where `unfiltered_writes = "refuse"`. Short: longer
/// messages make Neovim wait for Enter in narrow windows.
#[must_use]
pub fn refusal(connection: &str, found: &[UnfilteredWrite]) -> String {
    let lines: Vec<String> = found.iter().map(|w| w.line.to_string()).collect();
    format!(
        "{connection} refuses UPDATE/DELETE without WHERE (line {})",
        lines.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execute::{RunArgs, RunMode, plan};
    use crate::position::Encoding;

    fn found(text: &str) -> Vec<UnfilteredWrite> {
        let args = RunArgs {
            uri: String::new(),
            mode: RunMode::Buffer,
            position: None,
            range: None,
            first_line_bytes: None,
        };
        let planned = plan(text, Dialect::Postgres, &args, Encoding::default()).unwrap();
        find(text, &planned, Dialect::Postgres)
    }

    #[test]
    fn lists_each_write_with_its_line() {
        let text = "select 'ä';\n\ndelete\n  from t;\ndelete from t where a = 1;\n\
                    with d as (\n  delete from u\n) update v set a = 1";
        let found = found(text);
        let shown: Vec<_> = found.iter().map(|w| (w.line, w.sql.as_str())).collect();
        assert_eq!(
            shown,
            [
                (3, "delete from t"),
                (7, "delete from u ) update v set a = 1"),
                (8, "update v set a = 1"),
            ]
        );
        assert_eq!(
            refusal("prod", &found),
            "prod refuses UPDATE/DELETE without WHERE (line 3, 7, 8)"
        );
    }

    #[test]
    fn long_statements_are_cut() {
        let found = found(&format!("update t set a = '{}'", "ä".repeat(300)));
        assert_eq!(found[0].sql.chars().count(), MAX_SHOWN + 1);
        assert!(found[0].sql.ends_with('…'));
    }
}
