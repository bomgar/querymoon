//! Completion, hover and definition from an analysis result and the schema catalog.
//! Pure functions: the server feeds them, tests call them directly.

use crate::analysis::{CompletionContext, Cte, Expected, Reference, TableRef};
use querymoon_db::driver::RelationKind;
use querymoon_db::driver::catalog::{Catalog, ColumnInfo, RelationInfo};
use querymoon_db::split::Dialect;
use std::collections::HashSet;
use std::fmt::Write as _;
use tower_lsp_server::ls_types::{
    CompletionItem, CompletionItemKind, Documentation, MarkupContent, MarkupKind,
};

/// Keywords offered by completion (both dialects; the database rejects the rest).
pub const KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "JOIN",
    "LEFT JOIN",
    "RIGHT JOIN",
    "INNER JOIN",
    "FULL JOIN",
    "CROSS JOIN",
    "ON",
    "USING",
    "GROUP BY",
    "ORDER BY",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "UNION",
    "UNION ALL",
    "INTERSECT",
    "EXCEPT",
    "DISTINCT",
    "AS",
    "AND",
    "OR",
    "NOT",
    "IN",
    "EXISTS",
    "BETWEEN",
    "LIKE",
    "ILIKE",
    "IS NULL",
    "IS NOT NULL",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "INSERT INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE FROM",
    "RETURNING",
    "WITH",
    "RECURSIVE",
    "CREATE TABLE",
    "CREATE VIEW",
    "CREATE INDEX",
    "ALTER TABLE",
    "DROP TABLE",
    "ADD COLUMN",
    "PRIMARY KEY",
    "REFERENCES",
    "DEFAULT",
    "NULL",
    "TRUE",
    "FALSE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "EXPLAIN",
    "ASC",
    "DESC",
    "NULLS FIRST",
    "NULLS LAST",
    "OVER",
    "PARTITION BY",
    "WINDOW",
    "LATERAL",
    "ON CONFLICT",
    "DO NOTHING",
    "DO UPDATE",
];

/// A name as it must be written: quoted when it would not survive unquoted (odd
/// characters, upper case in PostgreSQL, a reserved word of the dialect).
#[must_use]
pub fn quote_if_needed(name: &str, dialect: Dialect) -> String {
    let mut chars = name.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        && match dialect {
            // PostgreSQL folds unquoted names to lower case.
            Dialect::Postgres => !name.chars().any(|c| c.is_ascii_uppercase()),
            // MySQL keeps the case of names, quoted or not.
            Dialect::Mysql | Dialect::Sqlite => true,
        }
        && !crate::reserved::is_reserved(name, dialect);
    if plain {
        name.to_owned()
    } else if dialect == Dialect::Mysql {
        format!("`{}`", name.replace('`', "``"))
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// What a table reference points to.
enum Target<'a> {
    Relation(&'a str, &'a RelationInfo),
    Cte(&'a Cte),
}

fn cte<'a>(ctes: &'a [Cte], name: &str) -> Option<&'a Cte> {
    ctes.iter().find(|c| same(&c.name, name))
}

fn target<'a>(table: &TableRef, ctes: &'a [Cte], catalog: &'a Catalog) -> Option<Target<'a>> {
    if table.schema.is_none()
        && let Some(cte) = cte(ctes, &table.name)
    {
        return Some(Target::Cte(cte));
    }
    catalog
        .relation(table.schema.as_deref(), &table.name)
        .map(|(schema, relation)| Target::Relation(schema, relation))
}

/// Column names (with type, if known) of a table reference.
fn columns_of(table: &TableRef, ctes: &[Cte], catalog: &Catalog) -> Vec<(String, String)> {
    columns_via(table, ctes, catalog, &mut HashSet::new())
}

/// [`columns_of`], expanding each CTE (or derived table) at most once: cycles such
/// as `a → b → a` end instead of overflowing the stack, and densely connected
/// CTEs stay linear (a second expansion would only repeat names already listed).
fn columns_via(
    table: &TableRef,
    ctes: &[Cte],
    catalog: &Catalog,
    expanded: &mut HashSet<String>,
) -> Vec<(String, String)> {
    match target(table, ctes, catalog) {
        Some(Target::Relation(_, relation)) => relation
            .columns
            .iter()
            .map(|c| (c.name.clone(), c.data_type.clone()))
            .collect(),
        Some(Target::Cte(cte)) => {
            if !expanded.insert(cte.name.to_ascii_lowercase()) {
                // Already expanded: a cycle, a CTE selecting from itself, or a
                // second way to the same CTE.
                return Vec::new();
            }
            let mut columns: Vec<(String, String)> = cte
                .columns
                .iter()
                .map(|c| (c.clone(), String::new()))
                .collect();
            for star in &cte.star_from {
                columns.extend(columns_via(star, ctes, catalog, expanded));
            }
            columns
        }
        None => Vec::new(),
    }
}

fn item(
    label: &str,
    kind: CompletionItemKind,
    detail: String,
    sort: char,
    insert: Option<String>,
) -> CompletionItem {
    CompletionItem {
        label: label.to_owned(),
        kind: Some(kind),
        detail: (!detail.is_empty()).then_some(detail),
        sort_text: Some(format!("{sort}{}", label.to_lowercase())),
        insert_text: insert.filter(|i| i != label),
        ..CompletionItem::default()
    }
}

fn relation_items(
    schema: &str,
    relations: &[RelationInfo],
    dialect: Dialect,
    sort: char,
) -> Vec<CompletionItem> {
    relations
        .iter()
        .map(|r| {
            let kind = match r.kind {
                RelationKind::Table => "table",
                RelationKind::View => "view",
            };
            item(
                &r.name,
                CompletionItemKind::STRUCT,
                format!("{kind} in {schema}"),
                sort,
                Some(quote_if_needed(&r.name, dialect)),
            )
        })
        .collect()
}

fn column_items(
    columns: Vec<(String, String)>,
    table: &str,
    dialect: Dialect,
    sort: char,
    seen: &mut HashSet<String>,
) -> Vec<CompletionItem> {
    columns
        .into_iter()
        .filter(|(name, _)| seen.insert(name.to_lowercase()))
        .map(|(name, data_type)| {
            let detail = if data_type.is_empty() {
                table.to_owned()
            } else {
                format!("{data_type} · {table}")
            };
            item(
                &name,
                CompletionItemKind::FIELD,
                detail,
                sort,
                Some(quote_if_needed(&name, dialect)),
            )
        })
        .collect()
}

fn function_items(catalog: &Catalog, schema: Option<&str>, sort: char) -> Vec<CompletionItem> {
    let mut seen = HashSet::new();
    catalog
        .functions
        .iter()
        .filter(|f| schema.is_none_or(|s| same(&f.schema, s)))
        .filter(|f| seen.insert(f.name.to_lowercase()))
        .map(|f| {
            let result = if f.result.is_empty() {
                String::new()
            } else {
                format!(" → {}", f.result)
            };
            item(
                &f.name,
                CompletionItemKind::FUNCTION,
                format!("{}({}){result}", f.name, f.arguments),
                sort,
                None,
            )
        })
        .collect()
}

fn keyword_items(sort: char) -> Vec<CompletionItem> {
    KEYWORDS
        .iter()
        .map(|k| item(k, CompletionItemKind::KEYWORD, String::new(), sort, None))
        .collect()
}

/// Completion without a qualifier: depends on what is expected at the cursor.
fn unqualified(
    ctx: &CompletionContext,
    catalog: &Catalog,
    dialect: Dialect,
) -> Vec<CompletionItem> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    let tables = |items: &mut Vec<CompletionItem>, sort: char| {
        for cte in &ctx.ctes {
            items.push(item(
                &cte.name,
                CompletionItemKind::STRUCT,
                "CTE".into(),
                sort,
                None,
            ));
        }
        for schema in catalog.search_path.iter().filter_map(|p| catalog.schema(p)) {
            items.extend(relation_items(
                &schema.name,
                &schema.relations,
                dialect,
                sort,
            ));
        }
        for schema in &catalog.schemas {
            items.push(item(
                &schema.name,
                CompletionItemKind::MODULE,
                "schema".into(),
                sort,
                Some(quote_if_needed(&schema.name, dialect)),
            ));
        }
    };
    match ctx.expected {
        Expected::Table => tables(&mut items, '0'),
        Expected::Column | Expected::Keyword => {
            let (columns, rest, keywords) = if ctx.expected == Expected::Column {
                ('0', '1', '3')
            } else {
                ('1', '2', '0')
            };
            for table in &ctx.tables {
                let label = table.alias.as_deref().unwrap_or(&table.name);
                items.extend(column_items(
                    columns_of(table, &ctx.ctes, catalog),
                    label,
                    dialect,
                    columns,
                    &mut seen,
                ));
            }
            for table in &ctx.tables {
                let label = table.alias.as_deref().unwrap_or(&table.name);
                items.push(item(
                    label,
                    CompletionItemKind::VARIABLE,
                    format!("{} in scope", table.name),
                    rest,
                    None,
                ));
            }
            items.extend(function_items(catalog, None, '2'));
            items.extend(keyword_items(keywords));
            if ctx.tables.is_empty() {
                tables(&mut items, rest);
            }
        }
    }
    items
}

/// Completion items for a context.
#[must_use]
pub fn complete(
    ctx: &CompletionContext,
    catalog: &Catalog,
    dialect: Dialect,
) -> Vec<CompletionItem> {
    let mut seen = HashSet::new();
    match ctx.qualifier.as_slice() {
        [q] => {
            // A table in scope (that exists: `from shop.|` is still being typed).
            if let Some(table) = ctx
                .tables
                .iter()
                .find(|t| t.answers_to(q) && target(t, &ctx.ctes, catalog).is_some())
            {
                return column_items(
                    columns_of(table, &ctx.ctes, catalog),
                    q,
                    dialect,
                    '0',
                    &mut seen,
                );
            }
            if let Some(schema) = catalog.schema(q) {
                let mut items = relation_items(&schema.name, &schema.relations, dialect, '0');
                if ctx.expected != Expected::Table {
                    items.extend(function_items(catalog, Some(&schema.name), '1'));
                }
                return items;
            }
            let unaliased = TableRef {
                schema: None,
                name: q.clone(),
                alias: None,
            };
            column_items(
                columns_of(&unaliased, &ctx.ctes, catalog),
                q,
                dialect,
                '0',
                &mut seen,
            )
        }
        [schema, table] => {
            let table = TableRef {
                schema: Some(schema.clone()),
                name: table.clone(),
                alias: None,
            };
            column_items(
                columns_of(&table, &ctx.ctes, catalog),
                &table.name,
                dialect,
                '0',
                &mut seen,
            )
        }
        [] => unqualified(ctx, catalog, dialect),
        _ => Vec::new(),
    }
}

/// What a reference resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    Relation {
        schema: String,
        name: String,
    },
    Column {
        schema: String,
        relation: String,
        column: String,
    },
    CteName(String),
    Schema(String),
    Function(String),
}

/// Resolves the name under the cursor.
#[must_use]
pub fn resolve(reference: &Reference, catalog: &Catalog) -> Option<Resolved> {
    let relation_of = |table: &TableRef| match target(table, &reference.ctes, catalog) {
        Some(Target::Relation(schema, r)) => Some(Resolved::Relation {
            schema: schema.to_owned(),
            name: r.name.clone(),
        }),
        Some(Target::Cte(cte)) => Some(Resolved::CteName(cte.name.clone())),
        None => None,
    };
    let column_of = |table: &TableRef, column: &str| match target(table, &reference.ctes, catalog) {
        Some(Target::Relation(schema, r)) => {
            r.columns
                .iter()
                .find(|c| same(&c.name, column))
                .map(|c| Resolved::Column {
                    schema: schema.to_owned(),
                    relation: r.name.clone(),
                    column: c.name.clone(),
                })
        }
        _ => None,
    };
    let function = |name: &str| {
        catalog
            .functions
            .iter()
            .find(|f| same(&f.name, name))
            .map(|f| Resolved::Function(f.name.clone()))
    };
    match reference.parts.as_slice() {
        [x] => reference
            .tables
            .iter()
            .find(|t| t.answers_to(x) || same(&t.name, x))
            .and_then(relation_of)
            .or_else(|| reference.tables.iter().find_map(|t| column_of(t, x)))
            .or_else(|| {
                catalog
                    .relation(None, x)
                    .map(|(schema, r)| Resolved::Relation {
                        schema: schema.to_owned(),
                        name: r.name.clone(),
                    })
            })
            .or_else(|| catalog.schema(x).map(|s| Resolved::Schema(s.name.clone())))
            .or_else(|| function(x)),
        [a, b] => {
            if let Some(table) = reference.tables.iter().find(|t| t.answers_to(a)) {
                return column_of(table, b);
            }
            if catalog.schema(a).is_some() {
                return catalog
                    .relation(Some(a), b)
                    .map(|(schema, r)| Resolved::Relation {
                        schema: schema.to_owned(),
                        name: r.name.clone(),
                    })
                    .or_else(|| function(b));
            }
            column_of(
                &TableRef {
                    schema: None,
                    name: a.clone(),
                    alias: None,
                },
                b,
            )
        }
        [s, t, c] => column_of(
            &TableRef {
                schema: Some(s.clone()),
                name: t.clone(),
                alias: None,
            },
            c,
        ),
        _ => None,
    }
}

fn column_line(c: &ColumnInfo) -> String {
    let mut line = format!("`{}` {}", c.name, c.data_type);
    if !c.nullable {
        line.push_str(" not null");
    }
    if c.primary_key {
        line.push_str(" · primary key");
    }
    line
}

/// Hover text (Markdown) for a resolved name.
#[must_use]
pub fn hover(
    resolved: &Resolved,
    reference: &Reference,
    catalog: &Catalog,
) -> Option<Documentation> {
    let text = match resolved {
        Resolved::Relation { schema, name } => {
            let (_, r) = catalog.relation(Some(schema), name)?;
            let kind = match r.kind {
                RelationKind::Table => "table",
                RelationKind::View => "view",
            };
            let mut text = format!("**{schema}.{}** · {kind}\n", r.name);
            if let Some(comment) = &r.comment {
                let _ = write!(text, "\n{comment}\n");
            }
            text.push('\n');
            for c in &r.columns {
                let _ = writeln!(text, "- {}", column_line(c));
            }
            text
        }
        Resolved::Column {
            schema,
            relation,
            column,
        } => {
            let (_, r) = catalog.relation(Some(schema), relation)?;
            let c = r.columns.iter().find(|c| same(&c.name, column))?;
            let mut text = format!("**{schema}.{relation}.{}**\n\n{}", c.name, column_line(c));
            if let Some(default) = &c.default {
                let _ = write!(text, " · default `{default}`");
            }
            text.push('\n');
            if let Some(comment) = &c.comment {
                let _ = write!(text, "\n{comment}\n");
            }
            text
        }
        Resolved::CteName(name) => {
            let cte = cte(&reference.ctes, name)?;
            let mut columns: Vec<String> = cte.columns.clone();
            columns.extend(
                cte.star_from
                    .iter()
                    .map(|t| format!("{}.*", t.alias.as_deref().unwrap_or(&t.name))),
            );
            format!(
                "**{}** · common table expression\n\ncolumns: {}\n",
                cte.name,
                columns.join(", ")
            )
        }
        Resolved::Schema(name) => {
            let schema = catalog.schema(name)?;
            format!(
                "**{}** · schema · {} tables and views\n",
                schema.name,
                schema.relations.len()
            )
        }
        Resolved::Function(name) => {
            let mut text = format!("**{name}** · function\n\n");
            for f in catalog
                .functions
                .iter()
                .filter(|f| same(&f.name, name))
                .take(10)
            {
                let schema = if f.schema.is_empty() {
                    String::new()
                } else {
                    format!("{}.", f.schema)
                };
                let result = if f.result.is_empty() {
                    String::new()
                } else {
                    format!(" → {}", f.result)
                };
                let _ = writeln!(text, "- `{schema}{}({}){result}`", f.name, f.arguments);
            }
            text
        }
    };
    Some(Documentation::MarkupContent(MarkupContent {
        kind: MarkupKind::Markdown,
        value: text,
    }))
}

/// The relation a reference points to, for "reveal in tree".
#[must_use]
pub fn relation_target(resolved: &Resolved) -> Option<(String, String)> {
    match resolved {
        Resolved::Relation { schema, name } => Some((schema.clone(), name.clone())),
        Resolved::Column {
            schema, relation, ..
        } => Some((schema.clone(), relation.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::SqlAnalysis;
    use crate::analysis::tolerant::Tolerant;
    use querymoon_db::driver::catalog::{FunctionInfo, SchemaCatalog};

    fn column(name: &str, data_type: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            nullable: name != "id",
            primary_key: name == "id",
            default: None,
            comment: None,
        }
    }

    fn catalog() -> Catalog {
        Catalog {
            schemas: vec![
                SchemaCatalog {
                    name: "public".into(),
                    relations: vec![RelationInfo {
                        name: "users".into(),
                        kind: RelationKind::Table,
                        comment: Some("People".into()),
                        columns: vec![
                            column("id", "bigint"),
                            column("name", "text"),
                            column("Email", "text"),
                        ],
                    }],
                },
                SchemaCatalog {
                    name: "shop".into(),
                    relations: vec![
                        RelationInfo {
                            name: "orders".into(),
                            kind: RelationKind::Table,
                            comment: None,
                            columns: vec![
                                column("id", "integer"),
                                column("total", "numeric(10,2)"),
                            ],
                        },
                        RelationInfo {
                            name: "open_orders".into(),
                            kind: RelationKind::View,
                            comment: None,
                            columns: vec![column("id", "integer")],
                        },
                    ],
                },
            ],
            functions: vec![
                FunctionInfo {
                    schema: "pg_catalog".into(),
                    name: "lower".into(),
                    arguments: "text".into(),
                    result: "text".into(),
                },
                FunctionInfo {
                    schema: "shop".into(),
                    name: "tax".into(),
                    arguments: "numeric".into(),
                    result: "numeric".into(),
                },
            ],
            search_path: vec!["public".into()],
        }
    }

    fn complete_at(sql: &str) -> Vec<CompletionItem> {
        let offset = sql.find('|').unwrap();
        let text = sql.replacen('|', "", 1);
        let ctx = Tolerant.completion_context(&text, offset, Dialect::Postgres);
        complete(&ctx, &catalog(), Dialect::Postgres)
    }

    fn labels(items: &[CompletionItem], kind: CompletionItemKind) -> Vec<&str> {
        items
            .iter()
            .filter(|i| i.kind == Some(kind))
            .map(|i| i.label.as_str())
            .collect()
    }

    fn resolve_at(sql: &str) -> Option<Resolved> {
        let offset = sql.find('|').unwrap();
        let text = sql.replacen('|', "", 1);
        let reference = Tolerant.reference_at(&text, offset, Dialect::Postgres)?;
        resolve(&reference, &catalog())
    }

    #[test]
    fn completes_columns_of_an_alias() {
        let items = complete_at("select u.| from users u");
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            ["id", "name", "Email"]
        );
        let email = items.iter().find(|i| i.label == "Email").unwrap();
        assert_eq!(email.insert_text.as_deref(), Some("\"Email\""));
        assert_eq!(email.detail.as_deref(), Some("text · u"));
        assert_eq!(
            items.iter().find(|i| i.label == "id").unwrap().insert_text,
            None
        );
    }

    #[test]
    fn completes_tables_schemas_and_schema_members() {
        let items = complete_at("select * from |");
        assert_eq!(labels(&items, CompletionItemKind::STRUCT), ["users"]);
        assert_eq!(
            labels(&items, CompletionItemKind::MODULE),
            ["public", "shop"]
        );
        let items = complete_at("select * from shop.|");
        assert_eq!(
            labels(&items, CompletionItemKind::STRUCT),
            ["orders", "open_orders"]
        );
        assert_eq!(
            labels(&items, CompletionItemKind::FUNCTION),
            Vec::<&str>::new()
        );
        let items = complete_at("select shop.|");
        assert_eq!(labels(&items, CompletionItemKind::FUNCTION), ["tax"]);
        let items = complete_at("select shop.orders.| from shop.orders");
        assert_eq!(labels(&items, CompletionItemKind::FIELD), ["id", "total"]);
        // Not in the search path, but the only table of that name.
        let items = complete_at("select orders.|");
        assert_eq!(labels(&items, CompletionItemKind::FIELD), ["id", "total"]);
        let items = complete_at("select nope.|");
        assert_eq!(items, Vec::new());
        let items = complete_at("select users.|");
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            ["id", "name", "Email"]
        );
    }

    #[test]
    fn unqualified_columns_come_from_all_tables_in_scope_once() {
        let items = complete_at("select | from users u join shop.orders o on true");
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            ["id", "name", "Email", "total"]
        );
        assert_eq!(labels(&items, CompletionItemKind::VARIABLE), ["u", "o"]);
        assert!(labels(&items, CompletionItemKind::FUNCTION).contains(&"lower"));
        assert!(labels(&items, CompletionItemKind::KEYWORD).contains(&"FROM"));
        // Columns sort before keywords here; at a statement start, keywords first.
        let field = items
            .iter()
            .find(|i| i.kind == Some(CompletionItemKind::FIELD))
            .unwrap();
        let keyword = items
            .iter()
            .find(|i| i.kind == Some(CompletionItemKind::KEYWORD))
            .unwrap();
        assert!(field.sort_text < keyword.sort_text);
        let start = complete_at("|");
        let keyword = start
            .iter()
            .find(|i| i.kind == Some(CompletionItemKind::KEYWORD))
            .unwrap();
        let table = start
            .iter()
            .find(|i| i.kind == Some(CompletionItemKind::STRUCT))
            .unwrap();
        assert!(keyword.sort_text < table.sort_text);
    }

    #[test]
    fn completes_columns_of_ddl_column_lists() {
        for sql in [
            "create index bla on users(|",
            "create unique index if not exists bla on only public.users using btree (id desc, |",
            "create index on users (id) include (|",
            "insert into users (id, |",
            "create table x (u bigint references users (|",
        ] {
            assert_eq!(
                labels(&complete_at(sql), CompletionItemKind::FIELD),
                ["id", "name", "Email"],
                "{sql}"
            );
        }
        let items = complete_at("create index bla on shop.orders (|");
        assert_eq!(labels(&items, CompletionItemKind::FIELD), ["id", "total"]);
        let items = complete_at("create index bla on |");
        assert_eq!(labels(&items, CompletionItemKind::STRUCT), ["users"]);
        let items = complete_at("alter table x add foreign key (a) references shop.|");
        assert_eq!(
            labels(&items, CompletionItemKind::STRUCT),
            ["orders", "open_orders"]
        );
    }

    #[test]
    fn completes_columns_of_the_altered_table() {
        for sql in [
            "alter table users alter column |",
            "alter table if exists only users drop column if exists |",
            "alter table users rename column |",
            "alter table users add check (|",
        ] {
            let items = complete_at(sql);
            assert_eq!(
                labels(&items, CompletionItemKind::FIELD),
                ["id", "name", "Email"],
                "{sql}"
            );
            assert_eq!(items[0].kind, Some(CompletionItemKind::FIELD), "{sql}");
        }
        let items = complete_at("alter table shop.orders add check (orders.|");
        assert_eq!(labels(&items, CompletionItemKind::FIELD), ["id", "total"]);
        let items = complete_at("alter table if exists |");
        assert_eq!(labels(&items, CompletionItemKind::STRUCT), ["users"]);
    }

    #[test]
    fn resolves_tables_of_ddl() {
        let users = Some(Resolved::Relation {
            schema: "public".into(),
            name: "users".into(),
        });
        assert_eq!(resolve_at("create index bla on us|ers (id)"), users);
        assert_eq!(resolve_at("alter table if exists us|ers add x int"), users);
        assert_eq!(
            resolve_at("alter table users add check (users.na|me <> '')"),
            Some(Resolved::Column {
                schema: "public".into(),
                relation: "users".into(),
                column: "name".into()
            })
        );
        assert_eq!(
            resolve_at("create table x (u int references us|ers (id))"),
            users
        );
        assert_eq!(
            resolve_at("create index bla on shop.ord|ers (id)"),
            Some(Resolved::Relation {
                schema: "shop".into(),
                name: "orders".into()
            })
        );
        assert_eq!(
            resolve_at("create index bla on shop.orders (tot|al)"),
            Some(Resolved::Column {
                schema: "shop".into(),
                relation: "orders".into(),
                column: "total".into()
            })
        );
    }

    #[test]
    fn completes_cte_columns() {
        let items = complete_at(
            "with t (a, b) as (select 1, 2), s as (select u.* from users u) select t.| from t",
        );
        assert_eq!(labels(&items, CompletionItemKind::FIELD), ["a", "b"]);
        let items = complete_at("with s as (select u.* from users u) select s.| from s");
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            ["id", "name", "Email"]
        );
        let items = complete_at("with s as (select 1 as x) select * from |");
        assert!(labels(&items, CompletionItemKind::STRUCT).contains(&"s"));
        // A recursive CTE selecting from itself does not loop.
        let items = complete_at("with recursive r as (select * from r) select r.| from r");
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn cte_cycles_end_and_keep_the_columns_before_the_cycle() {
        // Two CTEs selecting `*` from each other (#109), qualified and unqualified.
        let cycle = "with a as (select * from b), b as (select * from a)";
        let items = complete_at(&format!("{cycle} select a.| from a"));
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            Vec::<&str>::new()
        );
        let items = complete_at(&format!("{cycle} select | from a"));
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            Vec::<&str>::new()
        );
        // A longer cycle, with columns and a table reachable before it closes.
        let cycle = "with a as (select x, * from b), b as (select * from users, c), \
                     c as (select y, * from a)";
        let items = complete_at(&format!("{cycle} select a.| from a"));
        assert_eq!(
            labels(&items, CompletionItemKind::FIELD),
            ["x", "id", "name", "Email", "y"]
        );
        let items = complete_at(&format!("{cycle} select | from b"));
        let fields = labels(&items, CompletionItemKind::FIELD);
        for column in ["x", "id", "name", "Email", "y"] {
            assert!(fields.contains(&column), "{column} missing in {fields:?}");
        }
    }

    #[test]
    fn densely_connected_ctes_complete_quickly() {
        // 12 CTEs, each selecting `*` from all the others: following every path
        // would take 11! expansions; each CTE is expanded once instead.
        let names: Vec<String> = (0..12).map(|i| format!("c{i}")).collect();
        let defs: Vec<String> = names
            .iter()
            .map(|name| {
                let others: Vec<&str> = names
                    .iter()
                    .filter(|o| *o != name)
                    .map(String::as_str)
                    .collect();
                format!(
                    "{name} as (select {name}_col, * from {})",
                    others.join(", ")
                )
            })
            .collect();
        let sql = format!("with {} select c0.| from c0", defs.join(", "));
        let items = complete_at(&sql);
        let fields = labels(&items, CompletionItemKind::FIELD);
        assert_eq!(fields.len(), 12, "{fields:?}");
    }

    #[test]
    fn quotes_names_that_need_it() {
        assert_eq!(quote_if_needed("users", Dialect::Postgres), "users");
        assert_eq!(quote_if_needed("Users", Dialect::Postgres), "\"Users\"");
        assert_eq!(quote_if_needed("Users", Dialect::Sqlite), "Users");
        assert_eq!(quote_if_needed("my table", Dialect::Sqlite), "\"my table\"");
        assert_eq!(quote_if_needed("select", Dialect::Postgres), "\"select\"");
        assert_eq!(quote_if_needed("a\"b", Dialect::Postgres), "\"a\"\"b\"");
        // Reserved words of the dialect, not completion keywords.
        assert_eq!(quote_if_needed("user", Dialect::Postgres), "\"user\"");
        assert_eq!(quote_if_needed("order", Dialect::Postgres), "\"order\"");
        assert_eq!(quote_if_needed("order", Dialect::Sqlite), "\"order\"");
        assert_eq!(quote_if_needed("user", Dialect::Sqlite), "user");
        assert_eq!(quote_if_needed("key", Dialect::Postgres), "key");
        assert_eq!(quote_if_needed("key", Dialect::Sqlite), "\"key\"");
        // MySQL: backticks, case kept unquoted.
        assert_eq!(quote_if_needed("Users", Dialect::Mysql), "Users");
        assert_eq!(quote_if_needed("order", Dialect::Mysql), "`order`");
        assert_eq!(quote_if_needed("my`tab le", Dialect::Mysql), "`my``tab le`");
        assert_eq!(quote_if_needed("user", Dialect::Mysql), "user");
        assert_eq!(quote_if_needed("begin", Dialect::Postgres), "begin");
    }

    #[test]
    fn resolves_names_under_the_cursor() {
        assert_eq!(
            resolve_at("select o.tot|al from shop.orders o"),
            Some(Resolved::Column {
                schema: "shop".into(),
                relation: "orders".into(),
                column: "total".into()
            })
        );
        assert_eq!(
            resolve_at("select | o.total from shop.orders o").map(|_| ()),
            None
        );
        assert_eq!(
            resolve_at("select * from shop.ord|ers"),
            Some(Resolved::Relation {
                schema: "shop".into(),
                name: "orders".into()
            })
        );
        assert_eq!(
            resolve_at("select * from sh|op.orders"),
            Some(Resolved::Schema("shop".into()))
        );
        assert_eq!(
            resolve_at("select na|me from users"),
            Some(Resolved::Column {
                schema: "public".into(),
                relation: "users".into(),
                column: "name".into()
            })
        );
        assert_eq!(
            resolve_at("select * from us|ers"),
            Some(Resolved::Relation {
                schema: "public".into(),
                name: "users".into()
            })
        );
        assert_eq!(
            resolve_at("select u|.id from users u"),
            Some(Resolved::Relation {
                schema: "public".into(),
                name: "users".into()
            })
        );
        assert_eq!(
            resolve_at("select low|er('A')"),
            Some(Resolved::Function("lower".into()))
        );
        assert_eq!(
            resolve_at("with t as (select 1) select * from |t"),
            Some(Resolved::CteName("t".into()))
        );
        assert_eq!(
            resolve_at("select shop.orders.to|tal"),
            Some(Resolved::Column {
                schema: "shop".into(),
                relation: "orders".into(),
                column: "total".into()
            })
        );
        assert_eq!(
            resolve_at("select shop.ta|x(1)"),
            Some(Resolved::Function("tax".into()))
        );
        assert_eq!(
            resolve_at("select users.na|me"),
            Some(Resolved::Column {
                schema: "public".into(),
                relation: "users".into(),
                column: "name".into()
            })
        );
        assert_eq!(resolve_at("select nothing_he|re"), None);
    }

    fn markdown(doc: Option<Documentation>) -> String {
        match doc {
            Some(Documentation::MarkupContent(m)) => m.value,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn hovers_show_types_and_comments() {
        let text = "select u.name from users u";
        let reference = Tolerant.reference_at(text, 10, Dialect::Postgres).unwrap();
        let c = catalog();
        let resolved = resolve(&reference, &c).unwrap();
        let shown = markdown(hover(&resolved, &reference, &c));
        assert_eq!(shown, "**public.users.name**\n\n`name` text\n");
        let table = Resolved::Relation {
            schema: "public".into(),
            name: "users".into(),
        };
        let shown = markdown(hover(&table, &reference, &c));
        assert!(
            shown.starts_with("**public.users** · table\n\nPeople\n"),
            "{shown}"
        );
        assert!(
            shown.contains("- `id` bigint not null · primary key\n"),
            "{shown}"
        );
        let shown = markdown(hover(&Resolved::Schema("shop".into()), &reference, &c));
        assert_eq!(shown, "**shop** · schema · 2 tables and views\n");
        let shown = markdown(hover(&Resolved::Function("lower".into()), &reference, &c));
        assert!(shown.contains("`pg_catalog.lower(text) → text`"), "{shown}");
        let cte_text = "with t (a) as (select 1), s as (select u.* from users u) select * from s";
        let r = Tolerant
            .reference_at(cte_text, cte_text.len() - 1, Dialect::Postgres)
            .unwrap();
        let shown = markdown(hover(&Resolved::CteName("s".into()), &r, &c));
        assert_eq!(shown, "**s** · common table expression\n\ncolumns: u.*\n");
        assert!(hover(&Resolved::Schema("nope".into()), &reference, &c).is_none());
        let mut with_default = c.clone();
        with_default.schemas[0].relations[0].columns[1].default = Some("'x'".into());
        with_default.schemas[0].relations[0].columns[1].comment = Some("Full name".into());
        let shown = markdown(hover(&resolved, &reference, &with_default));
        assert_eq!(
            shown,
            "**public.users.name**\n\n`name` text · default `'x'`\n\nFull name\n"
        );
    }

    #[test]
    fn definition_targets_are_relations() {
        assert_eq!(
            relation_target(&Resolved::Column {
                schema: "s".into(),
                relation: "t".into(),
                column: "c".into()
            }),
            Some(("s".into(), "t".into()))
        );
        assert_eq!(relation_target(&Resolved::Schema("s".into())), None);
    }
}
