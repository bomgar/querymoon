//! PostgreSQL DDL, put together from the catalog (it has no `SHOW CREATE`):
//! `pg_get_*def` where the server prints a definition, the rest (tables,
//! sequences) from the catalog in the form `pg_dump` writes. Identifiers are
//! quoted by the server (`format('%I')`, `quote_ident`).
//!
//! The server prints names qualified relative to the `search_path`: the
//! queries run with an empty one (as `pg_dump` does), so every name is
//! qualified whatever the connection's default schema. That changes the
//! session, so the DDL is read on a session of its own.
//!
//! Not included: owners, grants, tablespaces, statistics settings.

use super::ddl::{DdlObject, not_found, terminated};
use super::postgres::{PgSession, search_path_sql};
use super::{ConstraintKind, DbError, RoutineKind};
use std::fmt::Write as _;
use tokio_postgres::Row;

/// The `contype` of a constraint kind.
fn contype(kind: ConstraintKind) -> &'static str {
    match kind {
        ConstraintKind::PrimaryKey => "p",
        ConstraintKind::ForeignKey => "f",
        ConstraintKind::Unique => "u",
        ConstraintKind::Check => "c",
        ConstraintKind::Exclusion => "x",
    }
}

/// `ALTER TABLE ... DISABLE TRIGGER` (or `ENABLE REPLICA` / `ALWAYS`) for a
/// trigger that does not simply fire (`tgenabled` other than `O`).
fn trigger_state(table: &str, trigger: &str, enabled: &str) -> Option<String> {
    let state = match enabled {
        "D" => "DISABLE",
        "R" => "ENABLE REPLICA",
        "A" => "ENABLE ALWAYS",
        _ => return None,
    };
    Some(format!("ALTER TABLE {table} {state} TRIGGER {trigger};"))
}

/// A column of `CREATE TABLE`, from a row of [`COLUMNS`].
fn column_line(r: &Row) -> String {
    let name: String = r.get(0);
    let data_type: String = r.get(1);
    let collation = r
        .get::<_, Option<String>>(6)
        .map_or_default(|c| format!(" COLLATE {c}"));
    let not_null: bool = r.get(2);
    let identity: String = r.get(3);
    let generated: String = r.get(4);
    let default: Option<String> = r.get(5);
    let value = match (generated.as_str(), identity.as_str(), default) {
        ("s", _, Some(expr)) => format!(" GENERATED ALWAYS AS ({expr}) STORED"),
        ("v", _, Some(expr)) => format!(" GENERATED ALWAYS AS ({expr}) VIRTUAL"),
        (_, "a" | "d", _) => {
            let when = if identity == "a" {
                "ALWAYS"
            } else {
                "BY DEFAULT"
            };
            let options = r
                .get::<_, Option<String>>(9)
                .map_or_else(String::new, |o| format!(" ({o})"));
            format!(" GENERATED {when} AS IDENTITY{options}")
        }
        (_, _, Some(expr)) => format!(" DEFAULT {expr}"),
        _ => String::new(),
    };
    let not_null = if not_null { " NOT NULL" } else { "" };
    format!("{name} {data_type}{collation}{value}{not_null}")
}

/// Columns of a relation (`$1` = its oid): quoted name, type, not null,
/// identity, generated, default or generation expression, collation when not
/// the type's, `COMMENT ON COLUMN` (`$2` = the quoted relation), local
/// (not inherited), an identity's sequence options.
const COLUMNS: &str = "select quote_ident(a.attname), \
     pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull, \
     a.attidentity::text, a.attgenerated::text, \
     pg_catalog.pg_get_expr(d.adbin, d.adrelid, true), \
     (select case when cn.nspname = 'pg_catalog' then quote_ident(co.collname) \
             else format('%I.%I', cn.nspname, co.collname) end \
      from pg_catalog.pg_collation co \
      join pg_catalog.pg_namespace cn on cn.oid = co.collnamespace \
      where co.oid = a.attcollation and a.attcollation <> t.typcollation), \
     (select format('COMMENT ON COLUMN %s.%I IS %L;', $2::text, a.attname, ds.description) \
      from pg_catalog.pg_description ds \
      where ds.objoid = a.attrelid and ds.classoid = 'pg_catalog.pg_class'::regclass \
        and ds.objsubid = a.attnum), \
     a.attislocal, \
     (select format('SEQUENCE NAME %s START WITH %s INCREMENT BY %s MINVALUE %s MAXVALUE %s \
                     CACHE %s%s', \
                    sd.objid::regclass, sq.seqstart, sq.seqincrement, sq.seqmin, sq.seqmax, \
                    sq.seqcache, case when sq.seqcycle then ' CYCLE' else '' end) \
      from pg_catalog.pg_depend sd \
      join pg_catalog.pg_sequence sq on sq.seqrelid = sd.objid \
      where sd.classid = 'pg_catalog.pg_class'::regclass \
        and sd.refclassid = 'pg_catalog.pg_class'::regclass \
        and sd.refobjid = a.attrelid and sd.refobjsubid = a.attnum and sd.deptype = 'i') \
     from pg_catalog.pg_attribute a \
     join pg_catalog.pg_type t on t.oid = a.atttypid \
     left join pg_catalog.pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum \
     where a.attrelid = $1 and a.attnum > 0 and not a.attisdropped \
     order by a.attnum";

/// A relation (`$1` schema, `$2` name): oid, `relkind`, quoted name,
/// `relpersistence`, options, partition key, partition bound with its parent,
/// inherited tables, row-level security (enabled, forced), view query,
/// `COMMENT ON` the relation (without its kind), foreign server and options.
const RELATION: &str = "select c.oid, c.relkind::text, format('%I.%I', n.nspname, c.relname), \
     c.relpersistence::text, array_to_string(c.reloptions, ', '), \
     case when c.relkind = 'p' then pg_catalog.pg_get_partkeydef(c.oid) end, \
     case when c.relispartition then pg_catalog.pg_get_expr(c.relpartbound, c.oid, true) end, \
     (select string_agg(format('%I.%I', pn.nspname, p.relname), ', ' order by i.inhseqno) \
      from pg_catalog.pg_inherits i \
      join pg_catalog.pg_class p on p.oid = i.inhparent \
      join pg_catalog.pg_namespace pn on pn.oid = p.relnamespace \
      where i.inhrelid = c.oid), \
     c.relrowsecurity, c.relforcerowsecurity, \
     case when c.relkind in ('v', 'm') then pg_catalog.pg_get_viewdef(c.oid, true) end, \
     (select format('%s.%I IS %L', quote_ident(n.nspname), c.relname, ds.description) \
      from pg_catalog.pg_description ds \
      where ds.objoid = c.oid and ds.classoid = 'pg_catalog.pg_class'::regclass \
        and ds.objsubid = 0), \
     (select quote_ident(s.srvname) from pg_catalog.pg_foreign_table f \
      join pg_catalog.pg_foreign_server s on s.oid = f.ftserver where f.ftrelid = c.oid), \
     (select string_agg(format('%I %L', split_part(o, '=', 1), \
                               substr(o, length(split_part(o, '=', 1)) + 2)), ', ') \
      from pg_catalog.pg_foreign_table f, unnest(f.ftoptions) o where f.ftrelid = c.oid) \
     from pg_catalog.pg_class c \
     join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
     where n.nspname = $1 and c.relname = $2 and c.relkind in ('r', 'p', 'f', 'v', 'm')";

/// `CONSTRAINT ...` lines of a table (`$1` = oid), defined on it (not
/// inherited), in the order primary key, unique, check, exclusion. Foreign
/// keys and constraints marked `NOT VALID` come later ([`ADDED_LATER`]).
const TABLE_CONSTRAINTS: &str = "select format('CONSTRAINT %I ', con.conname) \
     || pg_catalog.pg_get_constraintdef(con.oid, true) \
     from pg_catalog.pg_constraint con \
     where con.conrelid = $1 and con.contype in ('p', 'u', 'c', 'x') and con.conislocal \
       and con.convalidated \
     order by position(con.contype::text in 'pucx'), con.conname";

/// `ALTER TABLE ... ADD CONSTRAINT` of a table's foreign keys and of its
/// constraints marked `NOT VALID` (`$1` = oid, `$2` = the quoted table), after
/// its indexes, as `pg_dump` adds them: a foreign key may need a unique index
/// of the table, and in `CREATE TABLE` a `NOT VALID` constraint is validated.
const ADDED_LATER: &str = "select format('ALTER TABLE %s ADD CONSTRAINT %I ', $2::text, con.conname) \
     || pg_catalog.pg_get_constraintdef(con.oid, true) || ';' \
     from pg_catalog.pg_constraint con \
     where con.conrelid = $1 and con.contype in ('p', 'u', 'c', 'x', 'f') and con.conislocal \
       and (con.contype = 'f' or not con.convalidated) \
     order by position(con.contype::text in 'pucxf'), con.conname";

/// SQL for the `CREATE INDEX` of index `i` (`pg_index`, its `pg_class` as
/// `ic`), from `pg_get_indexdef` as `def.d`. A partitioned table's index is
/// printed `ON ONLY` the table, as `pg_dump` attaches each partition's index
/// after; without `ONLY` it is created on the partitions too, so it also works
/// on a table that has partitions already.
macro_rules! index_def {
    () => {
        "case when ic.relkind = 'I' \
              then overlay(def.d placing ' ON ' \
                           from strpos(def.d, quote_ident(ic.relname) || ' ON ONLY ') \
                                + length(quote_ident(ic.relname)) for 9) \
              else def.d end"
    };
}

/// `CREATE INDEX` of a relation's indexes (`$1` = oid) that no constraint
/// creates, and that are not an index of a parent's partitioned index.
const INDEXES: &str = concat!(
    "select ",
    index_def!(),
    " || ';' \
     from pg_catalog.pg_index i \
     join pg_catalog.pg_class ic on ic.oid = i.indexrelid \
     cross join lateral (select pg_catalog.pg_get_indexdef(i.indexrelid) d) def \
     where i.indrelid = $1 \
       and not exists (select 1 from pg_catalog.pg_constraint con \
                       where con.conindid = i.indexrelid and con.conrelid = i.indrelid \
                         and con.contype in ('p', 'u', 'x')) \
       and not ic.relispartition \
     order by ic.relname"
);

/// Triggers of a relation (`$1` = oid): `CREATE TRIGGER`, quoted name,
/// `tgenabled`, `COMMENT ON TRIGGER` (`$2` = the quoted relation).
const TRIGGERS: &str = "select pg_catalog.pg_get_triggerdef(t.oid, true) || ';', \
     quote_ident(t.tgname), t.tgenabled::text, \
     (select format('COMMENT ON TRIGGER %I ON %s IS %L;', t.tgname, $2::text, ds.description) \
      from pg_catalog.pg_description ds \
      where ds.objoid = t.oid and ds.classoid = 'pg_catalog.pg_trigger'::regclass) \
     from pg_catalog.pg_trigger t \
     where t.tgrelid = $1 and not t.tgisinternal and t.tgparentid = 0 \
     order by t.tgname";

/// Names of the sequences owned by a table's columns (`$1` = its oid), not
/// identity ones; in the table's schema (`serial` puts them there).
const OWNED_SEQUENCES: &str = "select s.relname::text \
     from pg_catalog.pg_depend d \
     join pg_catalog.pg_class s on s.oid = d.objid \
     join pg_catalog.pg_class t on t.oid = d.refobjid \
     where d.classid = 'pg_catalog.pg_class'::regclass and s.relkind = 'S' \
       and d.refclassid = 'pg_catalog.pg_class'::regclass and d.refobjid = $1 \
       and d.deptype = 'a' and s.relnamespace = t.relnamespace \
     order by s.relname";

/// `CREATE POLICY` of a table (`$1` schema, `$2` name, `$3` quoted table).
const POLICIES: &str = "select format('CREATE POLICY %I ON %s AS %s FOR %s TO %s', \
       p.policyname, $3::text, p.permissive, p.cmd, \
       (select string_agg(quote_ident(r), ', ') from unnest(p.roles) r)) \
     || coalesce(E'\\n    USING (' || p.qual || ')', '') \
     || coalesce(E'\\n    WITH CHECK (' || p.with_check || ')', '') || ';' \
     from pg_catalog.pg_policies p \
     where p.schemaname = $1 and p.tablename = $2 \
     order by p.policyname";

impl PgSession {
    /// The DDL of `object`, as statements. Clears the session's
    /// `search_path` (see the module): use a session of its own.
    ///
    /// # Errors
    ///
    /// The object is gone, has no DDL here (aggregates), or a query failed.
    pub async fn ddl(&self, object: &DdlObject) -> Result<Vec<String>, DbError> {
        // A routine is named by its arguments as the tree printed them, with
        // the connection's `search_path` (types on it unqualified): it is
        // found with that one before the path is cleared.
        let routine = match object {
            DdlObject::Routine {
                schema,
                name,
                routine_kind,
                arguments,
            } => {
                self.strings(&search_path_sql(self.schema().as_deref()), &[])
                    .await?;
                self.routine_oid(schema, name, *routine_kind, arguments)
                    .await?
            }
            _ => None,
        };
        self.strings(
            "select pg_catalog.set_config('search_path', '', false)",
            &[],
        )
        .await?;
        let statements = match object {
            DdlObject::Relation { schema, name } => self.relation_ddl(schema, name).await?,
            DdlObject::Routine { name, .. } => match routine {
                Some(oid) => self.routine_ddl(oid, name).await?,
                None => Vec::new(),
            },
            DdlObject::Sequence { schema, name } => self.sequence_ddl(schema, name).await?,
            DdlObject::Index {
                schema,
                relation,
                name,
            } => self.index_ddl(schema, relation, name).await?,
            DdlObject::Constraint {
                schema,
                relation,
                name,
                constraint_kind,
            } => self
                .strings(
                    "select format('ALTER TABLE %I.%I ADD CONSTRAINT %I ', \
                            n.nspname, c.relname, con.conname) \
                     || pg_catalog.pg_get_constraintdef(con.oid, true) || ';' \
                     from pg_catalog.pg_constraint con \
                     join pg_catalog.pg_class c on c.oid = con.conrelid \
                     join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                     where n.nspname = $1 and c.relname = $2 and con.conname = $3 \
                       and con.contype::text = $4",
                    &[schema, relation, name, &contype(*constraint_kind)],
                )
                .await?
                .iter()
                .map(|r| r.get(0))
                .collect(),
            DdlObject::Trigger {
                schema,
                relation,
                name,
            } => self.trigger_ddl(schema, relation, name).await?,
        };
        if statements.is_empty() {
            return Err(not_found(object));
        }
        Ok(statements)
    }

    async fn relation_ddl(&self, schema: &str, name: &str) -> Result<Vec<String>, DbError> {
        let rows = self.strings(RELATION, &[&schema, &name]).await?;
        let Some(r) = rows.first() else {
            return Ok(Vec::new());
        };
        let oid: u32 = r.get(0);
        let kind: String = r.get(1);
        let quoted: String = r.get(2);
        let options: Option<String> = r.get(4);
        let with = options
            .filter(|o| !o.is_empty())
            .map_or_default(|o| format!(" WITH ({o})"));
        let columns = self.strings(COLUMNS, &[&oid, &quoted]).await?;
        let mut statements = Vec::new();
        let comment_kind = match kind.as_str() {
            "v" | "m" => {
                let view: String = r.get::<_, Option<String>>(10).unwrap_or_default();
                let view = view.trim_end();
                let view = view.strip_suffix(';').unwrap_or(view);
                statements.push(if kind == "m" {
                    format!("CREATE MATERIALIZED VIEW {quoted}{with} AS\n{view}\nWITH DATA;")
                } else {
                    format!("CREATE VIEW {quoted}{with} AS\n{view};")
                });
                if kind == "m" {
                    "MATERIALIZED VIEW"
                } else {
                    "VIEW"
                }
            }
            _ => {
                // Sequences of its columns (`serial`) come first, so the
                // defaults that use them work; they are owned by the table after.
                let mut owned = Vec::new();
                for sequence in self.strings(OWNED_SEQUENCES, &[&oid]).await? {
                    let mut ddl = self
                        .sequence_ddl(schema, &sequence.get::<_, String>(0))
                        .await?;
                    if !ddl.is_empty() {
                        statements.push(ddl.remove(0));
                        owned.extend(ddl);
                    }
                }
                statements.push(self.create_table(r, &columns).await?);
                statements.extend(owned);
                if kind == "f" {
                    "FOREIGN TABLE"
                } else {
                    "TABLE"
                }
            }
        };
        let indexes = self.strings(INDEXES, &[&oid]).await?;
        statements.extend(indexes.iter().map(|i| i.get::<_, String>(0)));
        let later = self.strings(ADDED_LATER, &[&oid, &quoted]).await?;
        statements.extend(later.iter().map(|c| c.get::<_, String>(0)));
        for trigger in self.strings(TRIGGERS, &[&oid, &quoted]).await? {
            statements.push(trigger.get(0));
            let state = trigger_state(
                &quoted,
                &trigger.get::<_, String>(1),
                &trigger.get::<_, String>(2),
            );
            statements.extend(state);
            statements.extend(trigger.get::<_, Option<String>>(3));
        }
        if r.get::<_, bool>(8) {
            statements.push(format!("ALTER TABLE {quoted} ENABLE ROW LEVEL SECURITY;"));
        }
        if r.get::<_, bool>(9) {
            statements.push(format!("ALTER TABLE {quoted} FORCE ROW LEVEL SECURITY;"));
        }
        let policies = self.strings(POLICIES, &[&schema, &name, &quoted]).await?;
        statements.extend(policies.iter().map(|p| p.get::<_, String>(0)));
        if let Some(comment) = r.get::<_, Option<String>>(11) {
            statements.push(format!("COMMENT ON {comment_kind} {comment};"));
        }
        statements.extend(columns.iter().filter_map(|c| c.get::<_, Option<String>>(7)));
        Ok(statements)
    }

    /// `CREATE TABLE` (or `FOREIGN TABLE`, or a partition `PARTITION OF` its
    /// parent) from a row of [`RELATION`] and the table's columns.
    async fn create_table(&self, r: &Row, columns: &[Row]) -> Result<String, DbError> {
        let oid: u32 = r.get(0);
        let kind: String = r.get(1);
        let quoted: String = r.get(2);
        let persistence: String = r.get(3);
        let bound: Option<String> = r.get(6);
        let parents: Option<String> = r.get(7);
        let constraints = self.strings(TABLE_CONSTRAINTS, &[&oid]).await?;
        let constraints = constraints.iter().map(|c| c.get::<_, String>(0));
        let table = match (kind.as_str(), persistence.as_str()) {
            ("f", _) => "FOREIGN TABLE",
            (_, "u") => "UNLOGGED TABLE",
            _ => "TABLE",
        };
        let mut sql = format!("CREATE {table} {quoted}");
        // A partition takes its columns from its parent.
        let (lines, inherits): (Vec<String>, _) =
            if let (Some(_), Some(parent)) = (&bound, &parents) {
                let _ = write!(sql, " PARTITION OF {parent}");
                (constraints.collect(), None)
            } else {
                let local = columns.iter().filter(|c| c.get::<_, bool>(8));
                (local.map(column_line).chain(constraints).collect(), parents)
            };
        if !lines.is_empty() || bound.is_none() {
            sql.push_str(" (\n    ");
            sql.push_str(&lines.join(",\n    "));
            sql.push_str("\n)");
        }
        if let Some(bound) = &bound {
            let _ = write!(sql, "\n{bound}");
        }
        if let Some(parents) = inherits {
            let _ = write!(sql, "\nINHERITS ({parents})");
        }
        if let Some(key) = r.get::<_, Option<String>>(5) {
            let _ = write!(sql, "\nPARTITION BY {key}");
        }
        if let Some(options) = r.get::<_, Option<String>>(4).filter(|o| !o.is_empty()) {
            let _ = write!(sql, "\nWITH ({options})");
        }
        if let Some(server) = r.get::<_, Option<String>>(12) {
            let _ = write!(sql, "\nSERVER {server}");
            if let Some(options) = r.get::<_, Option<String>>(13) {
                let _ = write!(sql, "\nOPTIONS ({options})");
            }
        }
        sql.push(';');
        Ok(sql)
    }

    /// The oid of a routine named as the tree lists it.
    async fn routine_oid(
        &self,
        schema: &str,
        name: &str,
        kind: RoutineKind,
        arguments: &str,
    ) -> Result<Option<u32>, DbError> {
        let rows = self
            .strings(
                "select p.oid from pg_catalog.pg_proc p \
                 join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
                 where n.nspname = $1 and p.proname = $2 \
                   and pg_catalog.pg_get_function_identity_arguments(p.oid) = $3 \
                   and (p.prokind = 'p') = $4",
                &[
                    &schema,
                    &name,
                    &arguments,
                    &(kind == RoutineKind::Procedure),
                ],
            )
            .await?;
        Ok(rows.first().map(|r| r.get(0)))
    }

    async fn routine_ddl(&self, oid: u32, name: &str) -> Result<Vec<String>, DbError> {
        let rows = self
            .strings(
                "select p.prokind::text, \
                 case when p.prokind <> 'a' then pg_catalog.pg_get_functiondef(p.oid) end, \
                 (select format('COMMENT ON %s %I.%I(%s) IS %L;', \
                         case p.prokind when 'p' then 'PROCEDURE' else 'FUNCTION' end, \
                         n.nspname, p.proname, \
                         pg_catalog.pg_get_function_identity_arguments(p.oid), ds.description) \
                  from pg_catalog.pg_description ds \
                  where ds.objoid = p.oid and ds.classoid = 'pg_catalog.pg_proc'::regclass) \
                 from pg_catalog.pg_proc p \
                 join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
                 where p.oid = $1",
                &[&oid],
            )
            .await?;
        let Some(r) = rows.first() else {
            return Ok(Vec::new());
        };
        let Some(definition) = r.get::<_, Option<String>>(1) else {
            return Err(DbError(format!(
                "{name} is an aggregate function; its DDL cannot be shown"
            )));
        };
        let mut statements = vec![terminated(&definition)];
        statements.extend(r.get::<_, Option<String>>(2));
        Ok(statements)
    }

    async fn sequence_ddl(&self, schema: &str, name: &str) -> Result<Vec<String>, DbError> {
        let rows = self
            .strings(
                "select format('%I.%I', n.nspname, c.relname), \
                 pg_catalog.format_type(s.seqtypid, null), s.seqincrement, s.seqmin, s.seqmax, \
                 s.seqstart, s.seqcache, s.seqcycle, \
                 case when a.attname is not null \
                      then format('%I.%I.%I', tn.nspname, t.relname, a.attname) end, \
                 d.deptype::text, \
                 (select format('COMMENT ON SEQUENCE %I.%I IS %L;', \
                         n.nspname, c.relname, ds.description) \
                  from pg_catalog.pg_description ds \
                  where ds.objoid = c.oid and ds.classoid = 'pg_catalog.pg_class'::regclass) \
                 from pg_catalog.pg_sequence s \
                 join pg_catalog.pg_class c on c.oid = s.seqrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 left join pg_catalog.pg_depend d \
                   on d.classid = 'pg_catalog.pg_class'::regclass and d.objid = c.oid \
                  and d.refclassid = 'pg_catalog.pg_class'::regclass and d.deptype in ('a', 'i') \
                 left join pg_catalog.pg_class t on t.oid = d.refobjid \
                 left join pg_catalog.pg_namespace tn on tn.oid = t.relnamespace \
                 left join pg_catalog.pg_attribute a \
                   on a.attrelid = d.refobjid and a.attnum = d.refobjsubid \
                 where n.nspname = $1 and c.relname = $2",
                &[&schema, &name],
            )
            .await?;
        let Some(r) = rows.first() else {
            return Ok(Vec::new());
        };
        let quoted: String = r.get(0);
        let owner: Option<String> = r.get(8);
        let identity = r.get::<_, Option<String>>(9).as_deref() == Some("i");
        let mut statements = Vec::new();
        let mut create = String::new();
        if let (true, Some(column)) = (identity, &owner) {
            let _ = writeln!(
                create,
                "-- The sequence of the identity column {column}, created with it."
            );
        }
        let _ = write!(
            create,
            "CREATE SEQUENCE {quoted}\n    AS {}\n    INCREMENT BY {}\n    MINVALUE {}\n    \
             MAXVALUE {}\n    START WITH {}\n    CACHE {}\n    {}CYCLE;",
            r.get::<_, String>(1),
            r.get::<_, i64>(2),
            r.get::<_, i64>(3),
            r.get::<_, i64>(4),
            r.get::<_, i64>(5),
            r.get::<_, i64>(6),
            if r.get::<_, bool>(7) { "" } else { "NO " },
        );
        statements.push(create);
        if let (false, Some(column)) = (identity, owner) {
            statements.push(format!("ALTER SEQUENCE {quoted} OWNED BY {column};"));
        }
        statements.extend(r.get::<_, Option<String>>(10));
        Ok(statements)
    }

    async fn index_ddl(
        &self,
        schema: &str,
        relation: &str,
        name: &str,
    ) -> Result<Vec<String>, DbError> {
        // An index a constraint created is shown as that constraint.
        let rows = self
            .strings(
                concat!(
                    "select case when con.oid is null then ",
                    index_def!(),
                    " \
                        else format('ALTER TABLE %I.%I ADD CONSTRAINT %I ', \
                                    n.nspname, c.relname, con.conname) \
                             || pg_catalog.pg_get_constraintdef(con.oid, true) end || ';', \
                 (select format('COMMENT ON INDEX %I.%I IS %L;', n.nspname, ic.relname, \
                                ds.description) \
                  from pg_catalog.pg_description ds \
                  where ds.objoid = ic.oid and ds.classoid = 'pg_catalog.pg_class'::regclass) \
                 from pg_catalog.pg_index i \
                 join pg_catalog.pg_class ic on ic.oid = i.indexrelid \
                 cross join lateral (select pg_catalog.pg_get_indexdef(i.indexrelid) d) def \
                 join pg_catalog.pg_class c on c.oid = i.indrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 left join pg_catalog.pg_constraint con \
                   on con.conindid = i.indexrelid and con.conrelid = c.oid \
                  and con.contype in ('p', 'u', 'x') \
                 where n.nspname = $1 and c.relname = $2 and ic.relname = $3"
                ),
                &[&schema, &relation, &name],
            )
            .await?;
        Ok(rows.first().map_or_default(|r| {
            let mut statements = vec![r.get::<_, String>(0)];
            statements.extend(r.get::<_, Option<String>>(1));
            statements
        }))
    }

    async fn trigger_ddl(
        &self,
        schema: &str,
        relation: &str,
        name: &str,
    ) -> Result<Vec<String>, DbError> {
        let rows = self
            .strings(
                "select pg_catalog.pg_get_triggerdef(t.oid, true) || ';', \
                 format('%I.%I', n.nspname, c.relname), quote_ident(t.tgname), \
                 t.tgenabled::text, \
                 (select format('COMMENT ON TRIGGER %I ON %I.%I IS %L;', \
                                t.tgname, n.nspname, c.relname, ds.description) \
                  from pg_catalog.pg_description ds \
                  where ds.objoid = t.oid and ds.classoid = 'pg_catalog.pg_trigger'::regclass) \
                 from pg_catalog.pg_trigger t \
                 join pg_catalog.pg_class c on c.oid = t.tgrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = $1 and c.relname = $2 and t.tgname = $3 \
                   and not t.tgisinternal",
                &[&schema, &relation, &name],
            )
            .await?;
        Ok(rows.first().map_or_default(|r| {
            let mut statements = vec![r.get::<_, String>(0)];
            statements.extend(trigger_state(
                &r.get::<_, String>(1),
                &r.get::<_, String>(2),
                &r.get::<_, String>(3),
            ));
            statements.extend(r.get::<_, Option<String>>(4));
            statements
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_states_other_than_enabled_are_altered() {
        assert_eq!(trigger_state("s.t", "g", "O"), None);
        assert_eq!(
            trigger_state("s.t", "g", "D").as_deref(),
            Some("ALTER TABLE s.t DISABLE TRIGGER g;")
        );
        assert_eq!(
            trigger_state("s.t", "g", "R").as_deref(),
            Some("ALTER TABLE s.t ENABLE REPLICA TRIGGER g;")
        );
        assert_eq!(
            trigger_state("s.t", "g", "A").as_deref(),
            Some("ALTER TABLE s.t ENABLE ALWAYS TRIGGER g;")
        );
    }

    #[test]
    fn constraint_kinds_have_their_contype() {
        assert_eq!(contype(ConstraintKind::PrimaryKey), "p");
        assert_eq!(contype(ConstraintKind::ForeignKey), "f");
        assert_eq!(contype(ConstraintKind::Unique), "u");
        assert_eq!(contype(ConstraintKind::Check), "c");
        assert_eq!(contype(ConstraintKind::Exclusion), "x");
    }
}
