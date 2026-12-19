//! A tolerant, token-based [`SqlAnalysis`]: no full parse, so incomplete SQL works.
//!
//! It finds the statement at the cursor, splits it into parenthesised groups
//! (subqueries), collects table references (FROM/JOIN lists, INSERT INTO,
//! UPDATE, derived tables, CTEs, `CREATE INDEX ... ON`, `REFERENCES`, `ALTER TABLE`)
//! per group, and looks at the tokens just before the cursor to decide what is
//! expected there.

use super::lexer::{Kind, Token, tokenize};
use super::{CompletionContext, Cte, Expected, Reference, SqlAnalysis, TableRef};
use querymoon_db::split::{Dialect, split};

/// The tolerant analysis.
#[derive(Debug, Default, Clone, Copy)]
pub struct Tolerant;

/// Words that end a table reference or list (cannot be an alias).
const CLAUSE_WORDS: &[&str] = &[
    "from",
    "where",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "natural",
    "on",
    "using",
    "group",
    "order",
    "by",
    "having",
    "limit",
    "offset",
    "union",
    "intersect",
    "except",
    "as",
    "select",
    "into",
    "values",
    "set",
    "returning",
    "window",
    "lateral",
    "fetch",
    "for",
    "with",
    "and",
    "or",
    "not",
    "default",
    "do",
    "conflict",
    "when",
    "then",
];

/// Words after which a table name is expected.
const TABLE_WORDS: &[&str] = &["from", "join", "into", "update", "table"];

fn is_clause_word(t: &Token) -> bool {
    t.kind == Kind::Word && CLAUSE_WORDS.iter().any(|w| t.is(w))
}

/// In `CREATE [UNIQUE] INDEX [CONCURRENTLY] [IF NOT EXISTS] [name] ON [ONLY] table`,
/// the index of the token after which the table name follows (`ON`, or `ONLY`).
fn create_index_table_slot(st: &Statement) -> Option<usize> {
    let mut i = 0;
    if !st.token(i)?.is("create") {
        return None;
    }
    i += 1;
    if st.token(i)?.is("unique") {
        i += 1;
    }
    if !st.token(i)?.is("index") {
        return None;
    }
    let on = (i + 1..st.tokens.len())
        .take_while(|&j| st.tokens[j].kind != Kind::Open)
        .find(|&j| st.tokens[j].is("on"))?;
    Some(if st.token(on + 1).is_some_and(|t| t.is("only")) {
        on + 1
    } else {
        on
    })
}

/// After `TABLE` (`ALTER TABLE`, `CREATE TABLE`, ...): the index of the table name,
/// skipping `IF [NOT] EXISTS` and `ONLY`.
fn table_name_start(st: &Statement, mut i: usize) -> usize {
    while st
        .token(i)
        .is_some_and(|t| ["if", "not", "exists", "only"].iter().any(|w| t.is(w)))
    {
        i += 1;
    }
    i
}

/// Whether the table name follows the token at `p`: the last of the words
/// skipped by [`table_name_start`] after a `TABLE`.
fn is_table_name_slot(st: &Statement, p: usize) -> bool {
    (0..p)
        .rev()
        .find(|&j| st.tokens[j].is("table"))
        .is_some_and(|j| {
            let start = table_name_start(st, j + 1);
            start > j + 1 && start == p + 1
        })
}

/// Whether a column of the altered table follows the token at `p`:
/// `ALTER COLUMN`, `DROP COLUMN [IF EXISTS]`, `RENAME COLUMN`.
fn is_existing_column_slot(st: &Statement, p: usize) -> bool {
    let is = |i: usize, w: &str| st.token(i).is_some_and(|t| t.is(w));
    let column = if is(p, "exists") && p >= 3 && is(p - 1, "if") && is(p - 3, "drop") {
        p - 2
    } else {
        p
    };
    is(column, "column")
        && column >= 1
        && ["alter", "drop", "rename"]
            .iter()
            .any(|w| is(column - 1, w))
}

/// The statement around `offset`: its start (byte offset) and text. The last
/// statement starting before the cursor, unless it was terminated by `;` before it.
fn statement_at(text: &str, offset: usize, dialect: Dialect) -> (usize, &str) {
    let statements = split(text, dialect);
    let found = statements
        .iter()
        .rev()
        .find(|s| s.range.start <= offset)
        .filter(|s| {
            let terminated = text[..s.end].ends_with(';');
            !(terminated && offset >= s.end)
        });
    match found {
        Some(s) => {
            // Up to the cursor at least, so the word being typed is included.
            let end = s.end.max(offset).min(text.len());
            (s.range.start, &text[s.range.start..end])
        }
        None => (offset, ""),
    }
}

/// Tokens of the statement with absolute offsets, and the paren group of each.
struct Statement {
    tokens: Vec<Token>,
    /// Group of each token (0 = top level).
    group: Vec<usize>,
    /// Parent of each group.
    parent: Vec<usize>,
    /// The group opened by an `Open` token at index i (its body).
    opened: std::collections::HashMap<usize, usize>,
}

impl Statement {
    fn new(text: &str, offset: usize, dialect: Dialect) -> Self {
        let (base, sql) = statement_at(text, offset, dialect);
        let mut tokens = tokenize(sql, dialect);
        for t in &mut tokens {
            t.range = t.range.start + base..t.range.end + base;
        }
        let mut group = Vec::with_capacity(tokens.len());
        let mut parent = vec![0];
        let mut opened = std::collections::HashMap::new();
        let mut stack = vec![0];
        for (i, t) in tokens.iter().enumerate() {
            let current = *stack.last().unwrap_or(&0);
            match t.kind {
                Kind::Open => {
                    group.push(current);
                    let id = parent.len();
                    parent.push(current);
                    opened.insert(i, id);
                    stack.push(id);
                }
                Kind::Close => {
                    if stack.len() > 1 {
                        stack.pop();
                    }
                    group.push(*stack.last().unwrap_or(&0));
                }
                _ => group.push(current),
            }
        }
        Self {
            tokens,
            group,
            parent,
            opened,
        }
    }

    /// The group at byte `offset` (the innermost one containing it).
    fn group_at(&self, offset: usize) -> usize {
        let mut current = 0;
        for (i, t) in self.tokens.iter().enumerate() {
            if t.range.start >= offset {
                break;
            }
            current = match t.kind {
                Kind::Open => self.opened.get(&i).copied().unwrap_or(current),
                _ => self.group[i],
            };
        }
        current
    }

    /// `group` and all groups enclosing it.
    fn lineage(&self, mut group: usize) -> Vec<usize> {
        let mut chain = vec![group];
        while group != 0 {
            group = self.parent[group];
            chain.push(group);
        }
        chain
    }

    /// Index of the `Close` matching the `Open` at `open`, or the end.
    fn matching_close(&self, open: usize) -> usize {
        let body = self.opened.get(&open).copied();
        (open + 1..self.tokens.len())
            .find(|&j| {
                self.tokens[j].kind == Kind::Close
                    && Some(self.group[j]) != body
                    && self.group[j] == self.group[open]
            })
            .unwrap_or(self.tokens.len())
    }

    fn token(&self, i: usize) -> Option<&Token> {
        self.tokens.get(i)
    }
}

/// Parses `name(.name)*` at `i`; returns the parts and the index after them.
fn dotted(st: &Statement, mut i: usize) -> (Vec<String>, usize) {
    let mut parts = Vec::new();
    while let Some(t) = st.token(i) {
        if !t.is_name() || (t.kind == Kind::Word && is_clause_word(t) && parts.is_empty()) {
            break;
        }
        parts.push(t.text.clone());
        if st.token(i + 1).is_some_and(|d| d.kind == Kind::Dot) {
            i += 2;
        } else {
            i += 1;
            break;
        }
    }
    (parts, i)
}

/// A `[schema.]table` name without alias at `i`, and the index after it.
fn plain_table(st: &Statement, i: usize) -> (Option<TableRef>, usize) {
    let (mut parts, after) = dotted(st, i);
    let table = parts.pop().map(|name| TableRef {
        schema: parts.pop(),
        name,
        alias: None,
    });
    (table, after)
}

/// An optional `[AS] alias` at `i`.
fn alias(st: &Statement, mut i: usize) -> (Option<String>, usize) {
    if st.token(i).is_some_and(|t| t.is("as")) {
        i += 1;
    }
    match st.token(i) {
        Some(t) if t.kind == Kind::Quoted || (t.kind == Kind::Word && !is_clause_word(t)) => {
            (Some(t.text.clone()), i + 1)
        }
        _ => (None, i),
    }
}

/// Column names of a select list in the group opened at `open` (simple items:
/// `expr AS name`, `expr name`, `a.b` → `b`), and the tables it selects `*` from.
fn select_items(
    st: &Statement,
    open: usize,
    tables: &[(usize, TableRef)],
) -> (Vec<String>, Vec<TableRef>) {
    let Some(&body) = st.opened.get(&open) else {
        return (Vec::new(), Vec::new());
    };
    let close = st.matching_close(open);
    let Some(select) =
        (open + 1..close).find(|&j| st.group[j] == body && st.tokens[j].is("select"))
    else {
        return (Vec::new(), Vec::new());
    };
    let mut columns = Vec::new();
    let mut star = false;
    let mut item: Vec<&Token> = Vec::new();
    let flush = |item: &mut Vec<&Token>, columns: &mut Vec<String>, star: &mut bool| {
        match item.as_slice() {
            [.., last] if last.kind == Kind::Symbol && last.text == "*" => *star = true,
            [.., before, last]
                if last.is_name()
                    && (before.is("as")
                        || before.kind == Kind::Dot
                        || before.kind == Kind::Close
                        || before.is_name()
                        || before.kind == Kind::Literal) =>
            {
                columns.push(last.text.clone());
            }
            [only] if only.is_name() => columns.push(only.text.clone()),
            _ => {}
        }
        item.clear();
    };
    for j in select + 1..close {
        let t = &st.tokens[j];
        if st.group[j] != body {
            if t.kind == Kind::Open || t.kind == Kind::Close {
                item.push(t);
            }
            continue;
        }
        if t.is("from") {
            break;
        }
        if t.kind == Kind::Comma {
            flush(&mut item, &mut columns, &mut star);
        } else if !(t.is("distinct") || t.is("all")) || !item.is_empty() {
            item.push(t);
        }
    }
    flush(&mut item, &mut columns, &mut star);
    let star_from = if star {
        tables
            .iter()
            .filter(|(g, _)| *g == body)
            .map(|(_, t)| t.clone())
            .collect()
    } else {
        Vec::new()
    };
    (columns, star_from)
}

/// Table references and CTEs of the statement, each table with its group, and the
/// indices (into the tables) of derived tables' aliases: names in scope that
/// read no table themselves.
fn scope(st: &Statement) -> (Vec<(usize, TableRef)>, Vec<Cte>, Vec<usize>) {
    let mut tables: Vec<(usize, TableRef)> = Vec::new();
    let mut derived_aliases = Vec::new();
    // Derived tables and CTE bodies: (alias/name, open index, explicit columns).
    let mut derived: Vec<(String, usize, Vec<String>, bool)> = Vec::new();
    // The indexed table: in scope for the whole statement (column list, INCLUDE,
    // WHERE of a partial index).
    if let (Some(table), _) =
        create_index_table_slot(st).map_or((None, 0), |slot| plain_table(st, slot + 1))
    {
        tables.push((0, table));
    }
    let mut i = 0;
    while i < st.tokens.len() {
        let t = &st.tokens[i];
        let group = st.group[i];
        if t.is("references") {
            // A foreign key target: in scope only in its own column list.
            let (table, after) = plain_table(st, i + 1);
            if let Some(table) = table {
                tables.push((st.opened.get(&after).copied().unwrap_or(group), table));
            }
            i = after.max(i + 1);
            continue;
        }
        if t.is("table") {
            // `ALTER TABLE [IF EXISTS] [ONLY] t <action>`, `CREATE TABLE [IF NOT
            // EXISTS] t`, ...: the next word is an action, never an alias.
            let (table, after) = plain_table(st, table_name_start(st, i + 1));
            if let Some(table) = table {
                tables.push((group, table));
            }
            i = after.max(i + 1);
            continue;
        }
        if t.is("with") {
            // Record the CTEs, then keep scanning inside their bodies too.
            ctes(st, i + 1, &mut derived);
            i += 1;
            continue;
        }
        if TABLE_WORDS.iter().any(|w| t.is(w)) {
            let list = t.is("from");
            let mut j = i + 1;
            // The first derived table's body: scanned afterwards for its own
            // tables (in its group), like any other subquery.
            let mut first_body = None;
            loop {
                if st.token(j).is_some_and(|n| n.kind == Kind::Open) {
                    // Derived table: ( select ... ) [AS] alias
                    first_body.get_or_insert(j + 1);
                    let close = st.matching_close(j);
                    let (name, after) = alias(st, close + 1);
                    if let Some(name) = name {
                        derived.push((name.clone(), j, Vec::new(), false));
                        derived_aliases.push(tables.len());
                        tables.push((
                            group,
                            TableRef {
                                schema: None,
                                name,
                                alias: None,
                            },
                        ));
                    }
                    j = after;
                } else {
                    let (parts, after) = dotted(st, j);
                    if parts.is_empty() {
                        break;
                    }
                    let (alias_name, after) = alias(st, after);
                    let mut parts = parts;
                    let name = parts.pop().unwrap_or_default();
                    tables.push((
                        group,
                        TableRef {
                            schema: parts.pop(),
                            name,
                            alias: alias_name,
                        },
                    ));
                    j = after;
                }
                if list && st.token(j).is_some_and(|n| n.kind == Kind::Comma) {
                    j += 1;
                } else {
                    break;
                }
            }
            // Resume inside the first derived table. The rest of the list is
            // scanned again, which only acts on later derived tables' bodies.
            i = first_body.unwrap_or(j).max(i + 1);
            continue;
        }
        i += 1;
    }
    let ctes = derived
        .into_iter()
        .map(|(name, open, explicit, _)| {
            let (columns, star_from) = select_items(st, open, &tables);
            Cte {
                name,
                columns: if explicit.is_empty() {
                    columns
                } else {
                    explicit
                },
                star_from,
            }
        })
        .collect();
    (tables, ctes, derived_aliases)
}

/// Parses CTE definitions after WITH.
fn ctes(st: &Statement, mut i: usize, out: &mut Vec<(String, usize, Vec<String>, bool)>) {
    if st.token(i).is_some_and(|t| t.is("recursive")) {
        i += 1;
    }
    loop {
        let Some(name) = st.token(i).filter(|t| t.is_name()) else {
            return;
        };
        let name = name.text.clone();
        i += 1;
        let mut explicit = Vec::new();
        if st.token(i).is_some_and(|t| t.kind == Kind::Open) {
            let close = st.matching_close(i);
            explicit = (i + 1..close)
                .filter_map(|j| st.token(j).filter(|t| t.is_name()).map(|t| t.text.clone()))
                .collect();
            i = close + 1;
        }
        if st.token(i).is_some_and(|t| t.is("as")) {
            i += 1;
        }
        while st
            .token(i)
            .is_some_and(|t| t.is("not") || t.is("materialized"))
        {
            i += 1;
        }
        if !st.token(i).is_some_and(|t| t.kind == Kind::Open) {
            out.push((name, usize::MAX, explicit, true));
            return;
        }
        out.push((name, i, explicit, true));
        i = st.matching_close(i) + 1;
        if st.token(i).is_some_and(|t| t.kind == Kind::Comma) {
            i += 1;
        } else {
            return;
        }
    }
}

/// Tables visible from `group`.
fn visible(st: &Statement, tables: &[(usize, TableRef)], group: usize) -> Vec<TableRef> {
    let lineage = st.lineage(group);
    tables
        .iter()
        .filter(|(g, _)| lineage.contains(g))
        .map(|(_, t)| t.clone())
        .collect()
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl SqlAnalysis for Tolerant {
    fn completion_context(&self, text: &str, offset: usize, dialect: Dialect) -> CompletionContext {
        let offset = offset.min(text.len());
        let st = Statement::new(text, offset, dialect);
        // The word being typed.
        let prefix_start = text[..offset]
            .char_indices()
            .rev()
            .take_while(|&(_, c)| ident_char(c))
            .last()
            .map_or(offset, |(i, _)| i);
        let prefix = text[prefix_start..offset].to_owned();
        // Tokens before the word (the word itself may be a token ending at offset).
        let before: Vec<usize> = (0..st.tokens.len())
            .filter(|&i| st.tokens[i].range.end <= prefix_start)
            .collect();
        // Qualifier: name . name . (word)
        let mut qualifier = Vec::new();
        let mut k = before.len();
        while k >= 2 {
            let dot = &st.tokens[before[k - 1]];
            let name = &st.tokens[before[k - 2]];
            let adjacent = dot.kind == Kind::Dot
                && dot.range.end
                    == if qualifier.is_empty() {
                        prefix_start
                    } else {
                        st.tokens[before[k]].range.start
                    };
            if adjacent && name.is_name() && name.range.end == dot.range.start {
                qualifier.insert(0, name.text.clone());
                k -= 2;
            } else {
                break;
            }
        }
        let group = st.group_at(prefix_start);
        let previous = k.checked_sub(1).map(|p| before[p]);
        let table_slot = create_index_table_slot(&st);
        let expected = match previous.map(|p| (p, &st.tokens[p])) {
            None => Expected::Keyword,
            Some((p, t))
                if TABLE_WORDS.iter().any(|w| t.is(w))
                    || t.is("references")
                    || Some(p) == table_slot
                    || is_table_name_slot(&st, p) =>
            {
                Expected::Table
            }
            Some((p, _)) if is_existing_column_slot(&st, p) => Expected::Column,
            Some((p, t)) if t.kind == Kind::Comma => {
                // In a FROM list if the last clause word of this group is FROM.
                let clause = (0..p)
                    .rev()
                    .find(|&j| st.group[j] == st.group[p] && is_clause_word(&st.tokens[j]));
                if clause.is_some_and(|j| st.tokens[j].is("from")) {
                    Expected::Table
                } else {
                    Expected::Column
                }
            }
            Some((_, t)) if t.is_name() && !is_clause_word(t) && qualifier.is_empty() => {
                Expected::Keyword
            }
            Some(_) => Expected::Column,
        };
        let (tables, ctes, _) = scope(&st);
        CompletionContext {
            qualifier,
            prefix,
            prefix_start,
            expected,
            tables: visible(&st, &tables, group),
            ctes,
        }
    }

    fn reference_at(&self, text: &str, offset: usize, dialect: Dialect) -> Option<Reference> {
        let offset = offset.min(text.len());
        let st = Statement::new(text, offset, dialect);
        // The name under the cursor, else one ending right at it (`name|.x`).
        let at = st
            .tokens
            .iter()
            .position(|t| t.is_name() && t.range.start <= offset && offset < t.range.end)
            .or_else(|| {
                st.tokens
                    .iter()
                    .position(|t| t.is_name() && t.range.end == offset)
            })?;
        let mut parts = vec![st.tokens[at].text.clone()];
        let mut i = at;
        while i >= 2
            && st.tokens[i - 1].kind == Kind::Dot
            && st.tokens[i - 2].is_name()
            && st.tokens[i - 2].range.end == st.tokens[i - 1].range.start
            && st.tokens[i - 1].range.end == st.tokens[i].range.start
        {
            parts.insert(0, st.tokens[i - 2].text.clone());
            i -= 2;
        }
        let (tables, ctes, _) = scope(&st);
        Some(Reference {
            parts,
            range: st.tokens[at].range.clone(),
            tables: visible(&st, &tables, st.group[at]),
            ctes,
        })
    }
}

/// What a whole statement reads: every table reference (also in subqueries and
/// CTE bodies, CTE names as used), and whether it combines queries (`UNION`,
/// `INTERSECT`, `EXCEPT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reads {
    pub tables: Vec<TableRef>,
    pub compound: bool,
}

/// The tables a statement reads, from its tokens (no parse: an unusual
/// statement may list too many, e.g. `extract(year from d)` reads "d"). A derived
/// table's alias is no read; the tables inside it are.
#[must_use]
pub fn reads(sql: &str, dialect: Dialect) -> Reads {
    let st = Statement::new(sql, 0, dialect);
    let compound = st
        .tokens
        .iter()
        .any(|t| t.is("union") || t.is("intersect") || t.is("except"));
    let (tables, _, derived_aliases) = scope(&st);
    Reads {
        tables: tables
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !derived_aliases.contains(i))
            .map(|(_, (_, table))| table)
            .collect(),
        compound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_whole_statements() {
        let names = |sql: &str| -> Vec<String> {
            reads(sql, Dialect::Postgres)
                .tables
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        assert_eq!(
            names("select e.id, m.name from emp e join emp m on m.id = e.boss"),
            ["emp", "emp"]
        );
        assert_eq!(
            names("select * from t where id in (select max(id) from u)"),
            ["t", "u"]
        );
        assert_eq!(
            names("with x as (select * from t) select * from x a join x b on true"),
            ["t", "x", "x"]
        );
        assert_eq!(
            names("select * from orders o join (select * from orders) x on x.id = o.parent_id"),
            ["orders", "orders"]
        );
        assert_eq!(
            names("select * from (select * from (select id from a) i) o, (select 1 from b) p, c"),
            ["c", "a", "b"]
        );
        // A derived table named like the table it reads reads that table once.
        assert_eq!(
            names("select * from (select * from orders where status = 'open') orders"),
            ["orders"]
        );
        assert!(!reads("select a from t", Dialect::Postgres).compound);
        assert!(reads("select a from t union all select a from u", Dialect::Sqlite).compound);
        assert!(reads("select a from t except select a from u", Dialect::Postgres).compound);
    }

    /// Context at the `|` marker.
    fn context(sql: &str) -> CompletionContext {
        let offset = sql.find('|').expect("cursor marker");
        let text = sql.replacen('|', "", 1);
        Tolerant.completion_context(&text, offset, Dialect::Postgres)
    }

    fn reference(sql: &str) -> Option<Reference> {
        let offset = sql.find('|').expect("cursor marker");
        let text = sql.replacen('|', "", 1);
        Tolerant.reference_at(&text, offset, Dialect::Postgres)
    }

    fn table(schema: Option<&str>, name: &str, alias: Option<&str>) -> TableRef {
        TableRef {
            schema: schema.map(str::to_owned),
            name: name.into(),
            alias: alias.map(str::to_owned),
        }
    }

    #[test]
    fn qualified_column_with_alias_before_from() {
        let c = context("select u.na| from shop.users u");
        assert_eq!(c.qualifier, ["u"]);
        assert_eq!(c.prefix, "na");
        assert_eq!(c.expected, Expected::Column);
        assert_eq!(c.tables, [table(Some("shop"), "users", Some("u"))]);
        let c = context("select u.| from users as u");
        assert_eq!(c.qualifier, ["u"]);
        assert_eq!(c.prefix, "");
        assert_eq!(c.prefix_start, "select u.".len());
    }

    #[test]
    fn expects_tables_after_from_join_and_in_from_lists() {
        assert_eq!(context("select * from |").expected, Expected::Table);
        assert_eq!(context("select * from a, |").expected, Expected::Table);
        assert_eq!(
            context("select * from a join b on a.id = b.id left join |").expected,
            Expected::Table
        );
        assert_eq!(context("insert into |").expected, Expected::Table);
        assert_eq!(context("update |").expected, Expected::Table);
        let c = context("select * from shop.|");
        assert_eq!(
            (c.expected, c.qualifier.as_slice()),
            (Expected::Table, &["shop".to_owned()][..])
        );
    }

    #[test]
    fn expects_columns_or_keywords_elsewhere() {
        assert_eq!(context("|").expected, Expected::Keyword);
        assert_eq!(context("sel|").expected, Expected::Keyword);
        assert_eq!(context("select |").expected, Expected::Column);
        assert_eq!(context("select a, | from t").expected, Expected::Column);
        assert_eq!(
            context("select * from t where |").expected,
            Expected::Column
        );
        assert_eq!(
            context("select * from t where a = 1 and |").expected,
            Expected::Column
        );
        assert_eq!(context("select a |").expected, Expected::Keyword);
        assert_eq!(context("select * from t |").expected, Expected::Keyword);
    }

    #[test]
    fn collects_join_tables_and_list_tables() {
        let c = context("select | from a x, b join c on true left outer join d.e as y");
        assert_eq!(
            c.tables,
            [
                table(None, "a", Some("x")),
                table(None, "b", None),
                table(None, "c", None),
                table(Some("d"), "e", Some("y")),
            ]
        );
    }

    #[test]
    fn scopes_follow_subqueries() {
        // Inside the subquery: its own table and the outer one (correlation).
        let c = context("select * from a where exists (select 1 from b where b.x = | )");
        assert_eq!(c.tables, [table(None, "a", None), table(None, "b", None)]);
        // Outside it: only the outer table.
        let c = context("select | from a where exists (select 1 from b)");
        assert_eq!(c.tables, [table(None, "a", None)]);
    }

    #[test]
    fn understands_ctes_and_derived_tables() {
        let c = context(
            "with recent (id, total) as (select id, amount from orders), \
             named as (select o.id, sum(o.total) as s, c.* from orders o join customers c on true) \
             select | from recent r, (select 1 as one, x from t) d",
        );
        assert_eq!(c.ctes.len(), 3);
        assert_eq!(c.ctes[0].name, "recent");
        assert_eq!(c.ctes[0].columns, ["id", "total"]);
        assert_eq!(c.ctes[1].name, "named");
        assert_eq!(c.ctes[1].columns, ["id", "s"]);
        assert_eq!(
            c.ctes[1].star_from,
            [
                table(None, "orders", Some("o")),
                table(None, "customers", Some("c"))
            ]
        );
        assert_eq!(c.ctes[2].name, "d");
        assert_eq!(c.ctes[2].columns, ["one", "x"]);
        assert!(c.tables.contains(&table(None, "recent", Some("r"))));
        assert!(c.tables.contains(&table(None, "d", None)));
    }

    #[test]
    fn derived_tables_have_their_own_scope() {
        // Inside the derived table: its own tables (and the outer ones).
        let c = context("select * from a, (select | from users u) x");
        assert_eq!(
            c.tables,
            [
                table(None, "a", None),
                table(None, "x", None),
                table(None, "users", Some("u"))
            ]
        );
        let c = context("select * from a join (select * from b where b.| ) y on true");
        assert!(c.tables.contains(&table(None, "b", None)));
        // Outside it: only the derived table, not what it reads.
        let c = context("select | from (select * from orders) o");
        assert_eq!(c.tables, [table(None, "o", None)]);
        assert_eq!(c.ctes.len(), 1);
        assert_eq!(c.ctes[0].name, "o");
        assert_eq!(c.ctes[0].star_from, [table(None, "orders", None)]);
        let c = context("select | from t join (select x.* from x, y) j on true");
        assert_eq!(c.tables, [table(None, "t", None), table(None, "j", None)]);
        assert_eq!(
            c.ctes[0].star_from,
            [table(None, "x", None), table(None, "y", None)]
        );
    }

    #[test]
    fn insert_targets_are_in_scope_for_column_lists() {
        let c = context("insert into shop.orders (status, |) values (1, 2)");
        assert_eq!(c.expected, Expected::Column);
        assert_eq!(c.tables, [table(Some("shop"), "orders", None)]);
    }

    #[test]
    fn create_index_tables_are_in_scope_for_column_lists() {
        for sql in [
            "create index bla on t(|",
            "create index bla on t (a, |)",
            "create index bla on t (a desc, |",
            "create index bla on t (a asc nulls last, |",
            "CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS bla ON ONLY t USING btree (|)",
            "create index on t (lower(|))",
            "create index bla on t (a) include (|",
            "create index bla on t (a) where |",
        ] {
            let c = context(sql);
            assert_eq!(c.expected, Expected::Column, "{sql}");
            assert_eq!(c.tables, [table(None, "t", None)], "{sql}");
        }
        let c = context("create index bla on \"Shop\".\"My Orders\" (|");
        assert_eq!(c.tables, [table(Some("Shop"), "My Orders", None)]);
        let c = context("create index bla on shop.orders using gin (|");
        assert_eq!(c.tables, [table(Some("shop"), "orders", None)]);
        // The table name itself.
        assert_eq!(context("create index bla on |").expected, Expected::Table);
        assert_eq!(context("create index on only |").expected, Expected::Table);
        let c = context("create index bla on shop.|");
        assert_eq!(
            (c.expected, c.qualifier),
            (Expected::Table, vec!["shop".into()])
        );
        // Not an index: ON stays a join condition.
        let c = context("select * from a join b on |");
        assert_eq!(c.expected, Expected::Column);
        assert_eq!(c.tables.len(), 2);
    }

    #[test]
    fn foreign_key_targets_are_in_scope_for_their_column_list() {
        // The created/altered table itself is in scope too (`TABLE name`).
        let c = context("create table o (u int references shop.users (|");
        assert_eq!(c.expected, Expected::Column);
        assert_eq!(
            c.tables,
            [table(None, "o", None), table(Some("shop"), "users", None)]
        );
        let c = context(
            "create table o (a int, b int, constraint fk foreign key (a, b) \
             references \"T\" (x, |) on delete cascade)",
        );
        assert_eq!(c.tables, [table(None, "o", None), table(None, "T", None)]);
        // Only inside its own column list.
        let c = context("create table o (u int references users (id), check (|))");
        assert_eq!(c.tables, [table(None, "o", None)]);
        assert_eq!(
            context("create table o (u int references |").expected,
            Expected::Table
        );
        let r = reference("create table o (u int references us|ers (id))").unwrap();
        assert_eq!(r.parts, ["users"]);
    }

    #[test]
    fn alter_table_actions_are_not_aliases() {
        for sql in [
            "alter table o add check (o.|",
            "alter table o add column x int check (|",
            "ALTER TABLE IF EXISTS ONLY o ADD CONSTRAINT c CHECK (|",
            "alter table o drop constraint c, add check (|",
            "alter table o alter column a type text using |",
            "alter table o add foreign key (|",
            "alter table only o rename column a to b, add check (|",
        ] {
            let c = context(sql);
            assert_eq!(c.expected, Expected::Column, "{sql}");
            assert_eq!(c.tables, [table(None, "o", None)], "{sql}");
        }
        let c = context("alter table if exists shop.orders rename to x; select |");
        assert_eq!(c.tables, []);
        let c = context("alter table if exists shop.orders add check (|");
        assert_eq!(c.tables, [table(Some("shop"), "orders", None)]);
        let c = context("create table if not exists o (a int check (|");
        assert_eq!(c.tables, [table(None, "o", None)]);
        let r = reference("alter table o add check (o.a|)").unwrap();
        assert_eq!(r.parts, ["o", "a"]);
        assert_eq!(r.tables, [table(None, "o", None)]);
        let r = reference("alter table if exists shop.ord|ers add x int").unwrap();
        assert_eq!(r.parts, ["shop", "orders"]);
    }

    #[test]
    fn expects_the_table_after_alter_table_modifiers() {
        for sql in [
            "alter table |",
            "alter table if exists |",
            "alter table only |",
            "ALTER TABLE IF EXISTS ONLY |",
            "create table if not exists |",
        ] {
            assert_eq!(context(sql).expected, Expected::Table, "{sql}");
        }
        assert_eq!(
            context("alter table o add column x int not |").expected,
            Expected::Column
        );
    }

    #[test]
    fn expects_existing_columns_after_alter_drop_rename_column() {
        for sql in [
            "alter table o alter column |",
            "alter table o drop column |",
            "alter table o drop column if exists |",
            "ALTER TABLE o RENAME COLUMN |",
            "alter table o alter column a set not null, alter column |",
            "alter table o alter column na|",
        ] {
            let c = context(sql);
            assert_eq!(c.expected, Expected::Column, "{sql}");
            assert_eq!(c.tables, [table(None, "o", None)], "{sql}");
        }
        // A new column name: columns are not what is expected.
        for sql in [
            "alter table o add column |",
            "alter table o rename column a to |",
        ] {
            assert_eq!(context(sql).expected, Expected::Keyword, "{sql}");
        }
    }

    #[test]
    fn finds_the_create_index_table_under_the_cursor() {
        let r = reference("create index bla on shop.ord|ers (id)").unwrap();
        assert_eq!(r.parts, ["shop", "orders"]);
        assert_eq!(r.tables, [table(Some("shop"), "orders", None)]);
    }

    #[test]
    fn looks_only_at_the_statement_at_the_cursor() {
        let c = context("select * from a;\nselect | from b;\nselect * from c");
        assert_eq!(c.tables, [table(None, "b", None)]);
        // After a terminated statement, a new one starts.
        let c = context("select * from a;\n|");
        assert_eq!((c.expected, c.tables.len()), (Expected::Keyword, 0));
        // An unterminated statement continues on the next lines.
        let c = context("select *\nfrom a\nwhere |");
        assert_eq!(c.tables, [table(None, "a", None)]);
    }

    #[test]
    fn quoted_names_and_sqlite_brackets() {
        let c = context("select \"T\".| from \"My Table\" \"T\"");
        assert_eq!(c.qualifier, ["T"]);
        assert_eq!(c.tables, [table(None, "My Table", Some("T"))]);
        let text = "select x from [odd name] o where o.";
        let c = Tolerant.completion_context(text, text.len(), Dialect::Sqlite);
        assert_eq!(c.tables, [table(None, "odd name", Some("o"))]);
        assert_eq!(c.qualifier, ["o"]);
    }

    #[test]
    fn finds_the_reference_under_the_cursor() {
        let r = reference("select o.tot|al from shop.orders o").unwrap();
        assert_eq!(r.parts, ["o", "total"]);
        assert_eq!(r.range, "select o.".len().."select o.total".len());
        assert_eq!(r.tables, [table(Some("shop"), "orders", Some("o"))]);
        let r = reference("select * from shop.or|ders.x").unwrap();
        assert_eq!(r.parts, ["shop", "orders"]);
        let r = reference("select * from |shop.orders").unwrap();
        assert_eq!(r.parts, ["shop"]);
        assert!(reference("select 1 |+ 2").is_none());
        assert!(reference("select '|text'").is_none());
    }

    #[test]
    fn unfinished_sql_does_not_panic() {
        for sql in [
            "with |",
            "with x as (|",
            "select * from (|",
            "select * from (select * from t|",
            "select * from t where (a = (|",
            ") ) select | from t",
            "select | from",
            "insert into t (|",
            "create index|",
            "create index on|",
            "create index on only|",
            "create unique|",
            "create index x on t (a) include (|",
            "alter table t add foreign key (a) references|",
            "references (|",
            "table|",
            "alter table|",
            "alter table if exists|",
            "column|",
            "drop column if exists|",
            "exists|",
        ] {
            let _ = context(sql);
            let _ = reference(sql);
        }
    }
}
