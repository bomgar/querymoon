//! MySQL / MariaDB DDL: what `SHOW CREATE` prints. An index or constraint is
//! its line of `SHOW CREATE TABLE`, added with `ALTER TABLE`.

use super::ddl::{DdlObject, not_found, terminated};
use super::mysql::{MySession, literal, quote_ident};
use super::{ConstraintKind, DbError, RoutineKind};

/// Column `n` of the first row, if there is one and it is not `NULL`.
fn first(rows: Vec<Vec<Option<String>>>, n: usize) -> Option<String> {
    rows.into_iter().next()?.into_iter().nth(n).flatten()
}

/// The definition of an index or constraint in `SHOW CREATE TABLE` output,
/// without its trailing comma. A unique key and a foreign key may share a name:
/// `kind` (a constraint's) picks the line; `None` (an index) takes a key line.
fn table_line<'a>(create: &'a str, name: &str, kind: Option<ConstraintKind>) -> Option<&'a str> {
    let quoted = quote_ident(name);
    let key = format!("KEY {quoted} ");
    let constraint = format!("CONSTRAINT {quoted} ");
    create
        .lines()
        .map(|line| line.trim().trim_end_matches(','))
        .find(|line| {
            let primary = line.starts_with("PRIMARY KEY ");
            let index = !line.starts_with("CONSTRAINT ")
                && (line.starts_with(&key)
                    || line
                        .split_once(' ')
                        .is_some_and(|(_, rest)| rest.starts_with(&key)));
            match kind {
                None if name == "PRIMARY" => primary,
                Some(ConstraintKind::PrimaryKey) => primary,
                None | Some(ConstraintKind::Unique) => index,
                Some(ConstraintKind::ForeignKey) => {
                    line.starts_with(&constraint) && line.contains(" FOREIGN KEY ")
                }
                Some(ConstraintKind::Check | ConstraintKind::Exclusion) => {
                    line.starts_with(&constraint) && line.contains(" CHECK ")
                }
            }
        })
}

impl MySession {
    /// The DDL of `object`, as statements.
    ///
    /// # Errors
    ///
    /// The object is gone, its definition is hidden (missing privileges), or
    /// a query failed.
    pub async fn ddl(&self, object: &DdlObject) -> Result<Vec<String>, DbError> {
        let qualified =
            |schema: &str, name: &str| format!("{}.{}", quote_ident(schema), quote_ident(name));
        let statements = match object {
            DdlObject::Relation { schema, name } => self.relation_ddl(schema, name).await?,
            DdlObject::Routine {
                schema,
                name,
                routine_kind,
                ..
            } => {
                let kind = match routine_kind {
                    RoutineKind::Function => "function",
                    RoutineKind::Procedure => "procedure",
                };
                let sql = format!("show create {kind} {}", qualified(schema, name));
                let rows = self.shown(&sql).await?.unwrap_or_default();
                if rows.is_empty() {
                    return Err(not_found(object));
                }
                let Some(create) = first(rows, 2) else {
                    return Err(DbError(format!(
                        "the server does not show the definition of {name} (missing privileges)"
                    )));
                };
                vec![terminated(&create)]
            }
            DdlObject::Sequence { schema, name } => {
                let sql = format!("show create sequence {}", qualified(schema, name));
                let rows = self.shown(&sql).await?.unwrap_or_default();
                first(rows, 1).map(|c| terminated(&c)).into_iter().collect()
            }
            DdlObject::Index {
                schema,
                relation,
                name,
            } => self.table_part(schema, relation, name, None).await?,
            DdlObject::Constraint {
                schema,
                relation,
                name,
                constraint_kind,
            } => {
                self.table_part(schema, relation, name, Some(*constraint_kind))
                    .await?
            }
            DdlObject::Trigger { schema, name, .. } => {
                self.trigger_ddl(schema, name).await?.into_iter().collect()
            }
        };
        if statements.is_empty() {
            return Err(not_found(object));
        }
        Ok(statements)
    }

    /// Rows of a `SHOW CREATE`; `None` when the object does not exist.
    async fn shown(&self, sql: &str) -> Result<Option<Vec<Vec<Option<String>>>>, DbError> {
        match self.rows(sql).await {
            Ok(rows) => Ok(Some(rows)),
            // 1146 no such table, 1305 no such routine, 1347 not a view/sequence,
            // 1360 no such trigger: the message says "doesn't exist".
            Err(err) if err.0.contains("doesn't exist") || err.0.contains("does not exist") => {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    async fn create_table(&self, schema: &str, table: &str) -> Result<Option<String>, DbError> {
        let sql = format!(
            "show create table {}.{}",
            quote_ident(schema),
            quote_ident(table)
        );
        Ok(self.shown(&sql).await?.and_then(|rows| first(rows, 1)))
    }

    async fn relation_ddl(&self, schema: &str, name: &str) -> Result<Vec<String>, DbError> {
        // `SHOW CREATE TABLE` shows views too (as `CREATE VIEW`).
        let Some(create) = self.create_table(schema, name).await? else {
            return Ok(Vec::new());
        };
        let mut statements = vec![terminated(&create)];
        let triggers = self
            .rows(&format!(
                "select trigger_name from information_schema.triggers \
                 where event_object_schema = {} and event_object_table = {} \
                 order by action_timing, event_manipulation, action_order",
                literal(schema),
                literal(name)
            ))
            .await?;
        for trigger in triggers
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
        {
            statements.extend(self.trigger_ddl(schema, &trigger).await?);
        }
        Ok(statements)
    }

    async fn trigger_ddl(&self, schema: &str, name: &str) -> Result<Option<String>, DbError> {
        let sql = format!(
            "show create trigger {}.{}",
            quote_ident(schema),
            quote_ident(name)
        );
        Ok(self
            .shown(&sql)
            .await?
            .and_then(|rows| first(rows, 2))
            .map(|c| terminated(&c)))
    }

    async fn table_part(
        &self,
        schema: &str,
        table: &str,
        name: &str,
        kind: Option<ConstraintKind>,
    ) -> Result<Vec<String>, DbError> {
        let Some(create) = self.create_table(schema, table).await? else {
            return Ok(Vec::new());
        };
        // MariaDB prints a column's check in the column's line.
        let line = table_line(&create, name, kind).ok_or_else(|| {
            DbError(format!(
                "{name} is part of a column definition; see the DDL of {table}"
            ))
        })?;
        Ok(vec![format!(
            "ALTER TABLE {}.{} ADD {line};",
            quote_ident(schema),
            quote_ident(table)
        )])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CREATE: &str = "CREATE TABLE `t` (\n  \
        `id` int NOT NULL,\n  \
        `a` int DEFAULT NULL,\n  \
        `b` text,\n  \
        PRIMARY KEY (`id`),\n  \
        UNIQUE KEY `x` (`a`),\n  \
        KEY `by``b` (`b`(10)),\n  \
        FULLTEXT KEY `ft` (`b`),\n  \
        CONSTRAINT `x` FOREIGN KEY (`a`) REFERENCES `u` (`id`) ON DELETE CASCADE,\n  \
        CONSTRAINT `positive` CHECK ((`a` > 0))\n\
        ) ENGINE=InnoDB";

    #[test]
    fn finds_index_and_constraint_lines() {
        assert_eq!(
            table_line(CREATE, "PRIMARY", None),
            Some("PRIMARY KEY (`id`)")
        );
        assert_eq!(
            table_line(CREATE, "PRIMARY", Some(ConstraintKind::PrimaryKey)),
            Some("PRIMARY KEY (`id`)")
        );
        assert_eq!(table_line(CREATE, "x", None), Some("UNIQUE KEY `x` (`a`)"));
        assert_eq!(
            table_line(CREATE, "x", Some(ConstraintKind::Unique)),
            Some("UNIQUE KEY `x` (`a`)")
        );
        assert_eq!(
            table_line(CREATE, "x", Some(ConstraintKind::ForeignKey)),
            Some("CONSTRAINT `x` FOREIGN KEY (`a`) REFERENCES `u` (`id`) ON DELETE CASCADE")
        );
        assert_eq!(
            table_line(CREATE, "by`b", None),
            Some("KEY `by``b` (`b`(10))")
        );
        assert_eq!(
            table_line(CREATE, "ft", None),
            Some("FULLTEXT KEY `ft` (`b`)")
        );
        assert_eq!(
            table_line(CREATE, "positive", Some(ConstraintKind::Check)),
            Some("CONSTRAINT `positive` CHECK ((`a` > 0))")
        );
        assert_eq!(table_line(CREATE, "missing", None), None);
        assert_eq!(table_line(CREATE, "positive", None), None);
    }

    #[test]
    fn first_value_of_the_first_row() {
        assert_eq!(
            first(vec![vec![Some("a".into()), Some("b".into())]], 1).as_deref(),
            Some("b")
        );
        assert_eq!(first(vec![vec![Some("a".into()), None]], 1), None);
        assert_eq!(first(Vec::new(), 0), None);
    }
}
