//! The DDL of one database object, as statements (decision record 0039):
//! taken from the engine where it keeps or prints it (SQLite's schema table,
//! MySQL's `SHOW CREATE`), put together from the catalog on PostgreSQL.

use super::{ConstraintKind, RoutineKind};
use serde::Deserialize;

/// A database object whose DDL is asked for, as the tree names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum DdlObject {
    /// A table or view: with its indexes, constraints and triggers.
    #[serde(rename_all = "camelCase")]
    Relation { schema: String, name: String },
    /// A function or procedure; `arguments` as the tree lists them (they tell
    /// PostgreSQL's overloads apart).
    #[serde(rename_all = "camelCase")]
    Routine {
        schema: String,
        name: String,
        routine_kind: RoutineKind,
        arguments: String,
    },
    #[serde(rename_all = "camelCase")]
    Sequence { schema: String, name: String },
    #[serde(rename_all = "camelCase")]
    Index {
        schema: String,
        relation: String,
        name: String,
    },
    /// A named constraint; its kind tells a MySQL unique key and foreign key
    /// of the same name apart.
    #[serde(rename_all = "camelCase")]
    Constraint {
        schema: String,
        relation: String,
        name: String,
        constraint_kind: ConstraintKind,
    },
    #[serde(rename_all = "camelCase")]
    Trigger {
        schema: String,
        relation: String,
        name: String,
    },
}

impl DdlObject {
    /// The object's name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Relation { name, .. }
            | Self::Routine { name, .. }
            | Self::Sequence { name, .. }
            | Self::Index { name, .. }
            | Self::Constraint { name, .. }
            | Self::Trigger { name, .. } => name,
        }
    }
}

/// Statements as one text: a blank line between them, a newline at the end.
#[must_use]
pub fn ddl_text(statements: &[String]) -> String {
    let mut text = statements.join("\n\n");
    text.push('\n');
    text
}

/// A statement ending in exactly one `;` (engines print some with, some without).
pub(super) fn terminated(statement: &str) -> String {
    let trimmed = statement.trim_end();
    let body = trimmed.strip_suffix(';').unwrap_or(trimmed).trim_end();
    format!("{body};")
}

/// That an object is gone (dropped since the tree listed it).
pub(super) fn not_found(object: &DdlObject) -> super::DbError {
    super::DbError(format!(
        "{} no longer exists (refresh the connection)",
        object.name()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_become_text() {
        assert_eq!(ddl_text(&["a;".into(), "b\nc;".into()]), "a;\n\nb\nc;\n");
        assert_eq!(
            terminated("create view v as select 1"),
            "create view v as select 1;"
        );
        assert_eq!(terminated("select 1 ;\n"), "select 1;");
        assert_eq!(terminated("select 1;"), "select 1;");
    }

    #[test]
    fn objects_come_from_the_tree() {
        let object: DdlObject = serde_json::from_str(
            r#"{"kind":"routine","schema":"s","name":"f","routineKind":"function","arguments":"a integer"}"#,
        )
        .unwrap();
        assert_eq!(
            object,
            DdlObject::Routine {
                schema: "s".into(),
                name: "f".into(),
                routine_kind: RoutineKind::Function,
                arguments: "a integer".into(),
            }
        );
        assert_eq!(object.name(), "f");
        let object: DdlObject = serde_json::from_str(
            r#"{"kind":"constraint","schema":"s","relation":"t","name":"c","constraintKind":"foreignKey"}"#,
        )
        .unwrap();
        assert_eq!(
            not_found(&object).0,
            "c no longer exists (refresh the connection)"
        );
    }
}
