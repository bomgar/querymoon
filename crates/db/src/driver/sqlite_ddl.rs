//! SQLite DDL: the statements SQLite keeps in its schema table, as written.
//! Constraints are part of their table's statement, so they have none of their
//! own; neither do the indexes SQLite creates for them.

use super::DbError;
use super::ddl::{DdlObject, not_found, terminated};
use super::sqlite::{SqliteSession, quote_ident};

/// Why a constraint has no DDL of its own.
pub const CONSTRAINT_IN_TABLE: &str =
    "SQLite keeps constraints in the table's definition; see the table's DDL";

// SQLite omits the statement terminator in sqlite_schema. A final line
// comment can include even a trailing semicolon. Preserve the whole line
// and terminate separately when it could be a comment (also safe for literals).
fn schema_statement(sql: &str) -> String {
    let sql = sql.trim_end();
    if sql
        .lines()
        .next_back()
        .is_some_and(|line| line.contains("--"))
    {
        format!("{sql}\n;")
    } else {
        terminated(sql)
    }
}

impl SqliteSession {
    /// The DDL of `object`, as statements: a table or view with its indexes and
    /// triggers, an index, a trigger.
    ///
    /// # Errors
    ///
    /// The object is gone or has no DDL of its own (constraints, indexes
    /// created for them), or a query failed.
    pub async fn ddl(&self, object: &DdlObject) -> Result<Vec<String>, DbError> {
        let (schema, name, kinds, relation) = match object {
            DdlObject::Relation { schema, name } => (schema, name, "'table', 'view'", true),
            DdlObject::Index { schema, name, .. } => (schema, name, "'index'", false),
            DdlObject::Trigger { schema, name, .. } => (schema, name, "'trigger'", false),
            DdlObject::Constraint { .. } => return Err(DbError(CONSTRAINT_IN_TABLE.into())),
            DdlObject::Routine { .. } | DdlObject::Sequence { .. } => {
                return Err(not_found(object));
            }
        };
        let schema = quote_ident(schema);
        let own =
            format!("select sql from {schema}.sqlite_schema where type in ({kinds}) and name = ?1");
        // A relation's indexes (in name order), then its triggers; the
        // automatic indexes have no SQL. A trigger keeps the table's name as
        // written in it, in any case.
        let parts = format!(
            "select sql from {schema}.sqlite_schema \
             where type in ('index', 'trigger') and tbl_name = ?1 collate nocase \
             and sql is not null \
             order by type, name"
        );
        let name = name.clone();
        let rows: Vec<Option<String>> = self
            .with_conn(move |c| {
                let mut rows: Vec<Option<String>> = c
                    .prepare(&own)?
                    .query_map([&name], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                if relation && !rows.is_empty() {
                    let mut stmt = c.prepare(&parts)?;
                    for part in stmt.query_map([&name], |r| r.get(0))? {
                        rows.push(part?);
                    }
                }
                Ok(rows)
            })
            .await?;
        let mut rows = rows.into_iter();
        match rows.next() {
            None => Err(not_found(object)),
            Some(None) => Err(DbError(format!(
                "SQLite created {} for a constraint of its table; see the table's DDL",
                object.name()
            ))),
            Some(Some(first)) => Ok(std::iter::once(first)
                .chain(rows.flatten())
                .map(|s| schema_statement(&s))
                .collect()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ConnectTarget, ConstraintKind, RoutineKind, Session};
    use super::*;

    async fn session(dir: &std::path::Path) -> Session {
        let path = dir.join("ddl.sqlite");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "create table t (id integer primary key, name text unique, check (id > 0));
             create index t_by_name on t (name) where name is not null;
             create trigger t_b before delete on t begin select 1; end;
             create trigger t_a after insert on T begin select 2; end;
             create view v as select id from t;
             create table other (x);
             create index other_x on other (x);",
        )
        .unwrap();
        drop(conn);
        Session::connect(&ConnectTarget::Sqlite { path })
            .await
            .unwrap()
    }

    fn relation(name: &str) -> DdlObject {
        DdlObject::Relation {
            schema: "main".into(),
            name: name.into(),
        }
    }

    #[tokio::test]
    async fn tables_come_with_their_indexes_and_triggers() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(dir.path()).await;
        assert_eq!(
            session.ddl(&relation("t")).await.unwrap(),
            [
                "CREATE TABLE t (id integer primary key, name text unique, check (id > 0));",
                "CREATE INDEX t_by_name on t (name) where name is not null;",
                "CREATE TRIGGER t_a after insert on T begin select 2; end;",
                "CREATE TRIGGER t_b before delete on t begin select 1; end;",
            ]
        );
        assert_eq!(
            session.ddl(&relation("v")).await.unwrap(),
            ["CREATE VIEW v as select id from t;"]
        );
        let index = DdlObject::Index {
            schema: "main".into(),
            relation: "other".into(),
            name: "other_x".into(),
        };
        assert_eq!(
            session.ddl(&index).await.unwrap(),
            ["CREATE INDEX other_x on other (x);"]
        );
        let trigger = DdlObject::Trigger {
            schema: "main".into(),
            relation: "t".into(),
            name: "t_b".into(),
        };
        assert_eq!(
            session.ddl(&trigger).await.unwrap(),
            ["CREATE TRIGGER t_b before delete on t begin select 1; end;"]
        );
    }

    #[tokio::test]
    async fn a_view_ending_in_a_comment_replays_with_its_trigger() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(dir.path()).await;
        let db = rusqlite::Connection::open(dir.path().join("ddl.sqlite")).unwrap();
        db.execute_batch(
            "create view commented as select id from t -- keep this\n;
            create trigger remove_row instead of delete on commented
            begin delete from t where id = old.id; end;",
        )
        .unwrap();
        let ddl = session.ddl(&relation("commented")).await.unwrap();
        assert_eq!(ddl.len(), 2);
        assert!(ddl[0].ends_with("-- keep this\n;"), "{ddl:?}");
        db.execute_batch("drop view commented;").unwrap();
        db.execute_batch(&crate::driver::ddl_text(&ddl)).unwrap();
        assert_eq!(session.ddl(&relation("commented")).await.unwrap(), ddl);
    }

    #[tokio::test]
    async fn constraints_and_missing_objects_have_no_ddl() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(dir.path()).await;
        let auto = DdlObject::Index {
            schema: "main".into(),
            relation: "t".into(),
            name: "sqlite_autoindex_t_1".into(),
        };
        assert_eq!(
            session.ddl(&auto).await.unwrap_err().0,
            "SQLite created sqlite_autoindex_t_1 for a constraint of its table; \
             see the table's DDL"
        );
        let constraint = DdlObject::Constraint {
            schema: "main".into(),
            relation: "t".into(),
            name: "c".into(),
            constraint_kind: ConstraintKind::Check,
        };
        assert_eq!(
            session.ddl(&constraint).await.unwrap_err().0,
            CONSTRAINT_IN_TABLE
        );
        assert_eq!(
            session.ddl(&relation("gone")).await.unwrap_err().0,
            "gone no longer exists (refresh the connection)"
        );
        let routine = DdlObject::Routine {
            schema: "main".into(),
            name: "f".into(),
            routine_kind: RoutineKind::Function,
            arguments: String::new(),
        };
        assert!(session.ddl(&routine).await.is_err());
        // An index is not a table.
        assert!(session.ddl(&relation("other_x")).await.is_err());
    }
}
