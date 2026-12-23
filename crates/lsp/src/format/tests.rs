use super::*;

fn with(sql: &str, dialect: Dialect, scope: &Scope) -> String {
    let edits = format(sql, Some(dialect), &Indent::new(4, true), scope).expect("formats");
    apply(sql, &edits)
}

fn fmt(sql: &str) -> String {
    with(sql, Dialect::Postgres, &Scope::Document)
}

/// Formats and checks that formatting the result again changes nothing.
#[track_caller]
fn check(sql: &str, expected: &str) {
    let formatted = fmt(sql);
    assert_eq!(formatted, expected);
    assert_eq!(fmt(&formatted), expected, "formatting is not stable");
}

#[test]
fn incomplete_distinct_on_formats_without_a_group() {
    check("SELECT  DISTINCT ON", "SELECT DISTINCT ON");
    check("SELECT DISTINCT ON;", "SELECT DISTINCT ON;");
}

#[test]
fn clauses_start_lines_and_lists_get_one_item_per_line() {
    check(
        "select id, name from users where id = 1 order by name",
        "select\n    id,\n    name\nfrom users\nwhere id = 1\norder by name",
    );
    check("SELECT * FROM t", "SELECT *\nFROM t");
    check(
        "select   a,b   from t group by a, b having count(*) > 1 limit 10 offset 5",
        "select\n    a,\n    b\nfrom t\ngroup by\n    a,\n    b\nhaving count(*) > 1\nlimit 10\noffset 5",
    );
}

#[test]
fn keeps_case_and_tokens_and_only_normalizes_spacing() {
    check(
        "SeLeCt  x+1 ,  f( a , b )  FrOm t",
        "SeLeCt\n    x+1,\n    f(a, b)\nFrOm t",
    );
    check("select t.a::int from t", "select t.a::int\nfrom t");
}

#[test]
fn conditions_break_at_and_or_but_not_between() {
    check(
        "select 1 from t where a = 1 and b between 2 and 3 or (c = 4 and d = 5)",
        "select 1\nfrom t\nwhere a = 1\n    and b between 2 and 3\n    or (c = 4 and d = 5)",
    );
    check(
        "select 1 from t where a is distinct from b",
        "select 1\nfrom t\nwhere a is distinct from b",
    );
}

#[test]
fn joins_are_clauses_with_conditions() {
    check(
        "select * from a left outer join b on b.id = a.id and b.x = 1 join c using (id) cross join d",
        "select *\nfrom a\nleft outer join b on b.id = a.id\n    and b.x = 1\njoin c using (id)\ncross join d",
    );
    // `left(...)` is a function, not a join.
    check(
        "select left(name, 2) from t",
        "select left(name, 2)\nfrom t",
    );
}

#[test]
fn subqueries_are_indented_blocks() {
    check(
        "select * from (select a, b from t) as x where x.a in (select a from u where u.ok)",
        "select *\nfrom (\n    select\n        a,\n        b\n    from t\n) as x\nwhere x.a in (\n    select a\n    from u\n    where u.ok\n)",
    );
    check(
        "select 1 from t where a = 1 and b in (select b from u)",
        "select 1\nfrom t\nwhere a = 1\n    and b in (\n        select b\n        from u\n    )",
    );
    // Inside other parentheses, too; empty and plain parentheses stay inline.
    check(
        "select coalesce((select max(x) from t), 0), now()",
        "select\n    coalesce((\n        select max(x)\n        from t\n    ), 0),\n    now()",
    );
}

#[test]
fn ctes_and_set_operations() {
    check(
        "with a as (select 1) select * from a",
        "with a as (\n    select 1\n)\nselect *\nfrom a",
    );
    check(
        "with recursive a as (select 1), b as (select 2) select * from a union all select * from b",
        "with recursive\n    a as (\n        select 1\n    ),\n    b as (\n        select 2\n    )\nselect *\nfrom a\nunion all\nselect *\nfrom b",
    );
}

#[test]
fn case_expressions() {
    check(
        "select id, case when a then 1 when b then case when c then 2 end else 3 end as k from t",
        "select\n    id,\n    case\n        when a then 1\n        when b then case\n            when c then 2\n        end\n        else 3\n    end as k\nfrom t",
    );
    // Inside function parentheses CASE stays inline.
    check(
        "select sum(case when a then 1 else 0 end) from t",
        "select sum(case when a then 1 else 0 end)\nfrom t",
    );
}

#[test]
fn select_modifiers_stay_on_its_line() {
    check(
        "select distinct on (a) a, b from t",
        "select distinct on (a)\n    a,\n    b\nfrom t",
    );
    check(
        "select sql_no_cache straight_join a from t straight_join u",
        "select sql_no_cache straight_join a\nfrom t\nstraight_join u",
    );
}

#[test]
fn insert_update_delete() {
    check(
        "insert into t (a, b) values (1, 2), (3, 4) on conflict (a) do update set b = excluded.b returning *",
        "insert into t (a, b)\nvalues\n    (1, 2),\n    (3, 4)\non conflict (a) do update\nset b = excluded.b\nreturning *",
    );
    check(
        "insert or replace into t default values",
        "insert or replace into t default values",
    );
    check(
        "insert into t select * from u",
        "insert into t\nselect *\nfrom u",
    );
    check(
        "update t set a = 1, b = 2 where id = 3",
        "update t\nset\n    a = 1,\n    b = 2\nwhere id = 3",
    );
    check("delete from t where id = 1", "delete from t\nwhere id = 1");
    check(
        "insert into t values (1) on duplicate key update a = 1, b = 2",
        "insert into t\nvalues (1)\non duplicate key update\n    a = 1,\n    b = 2",
    );
    check(
        "select a from t for update skip locked",
        "select a\nfrom t\nfor update skip locked",
    );
    check("replace into t values (1)", "replace into t\nvalues (1)");
    check(
        "select replace(a, 'x', 'y') from t",
        "select replace(a, 'x', 'y')\nfrom t",
    );
}

#[test]
fn comments_stay_where_they_are() {
    check(
        "select a, -- first\n  b /* second */ from t",
        "select\n    a, -- first\n    b /* second */\nfrom t",
    );
    check(
        "select a,\n-- about b\nb\nfrom t",
        "select\n    a,\n    -- about b\n    b\nfrom t",
    );
    check(
        "select a\n/* about from */\nfrom t",
        "select a\n/* about from */\nfrom t",
    );
    check("select a\n/* c */ from t", "select a\n/* c */ from t");
    check("select a /* c */ from t", "select a /* c */\nfrom t");
    check(
        "select a -- c\n+ b from t",
        "select a -- c\n    + b\nfrom t",
    );
}

#[test]
fn statements_are_separated_by_at_most_one_blank_line() {
    check(
        "\n\n  select 1 ;select 2;\n\n\n\nselect 3 -- end\n;  \n\n",
        "select 1;\nselect 2;\n\nselect 3 -- end\n;\n",
    );
    check(
        "-- header\n\n\nselect 1;  -- note\n",
        "-- header\n\nselect 1; -- note\n",
    );
    check("/* hint */ select 1", "/* hint */ select 1");
    check("select 1", "select 1");
}

#[test]
fn other_statements_keep_their_inner_layout() {
    let ddl = "create table t (\n  id int,   name text\n)  ;\n\n\n\ncreate function f() returns int as $$\n  select   1;\n$$ language sql;\n";
    assert_eq!(
        fmt(ddl),
        "create table t (\n  id int,   name text\n);\n\ncreate function f() returns int as $$\n  select   1;\n$$ language sql;\n"
    );
    // Unbalanced parentheses: left as they are.
    assert_eq!(fmt("select (a  from t"), "select (a  from t");
}

#[test]
fn postgres_string_continuation_keeps_its_line_break() {
    check(
        "select 'a'\n'b', 'c' 'd' from t",
        "select\n    'a'\n        'b',\n    'c' 'd'\nfrom t",
    );
}

#[test]
fn dialects_quote_and_comment_differently() {
    let mysql = |sql| with(sql, Dialect::Mysql, &Scope::Document);
    assert_eq!(
        mysql("select `a b`, \"x\" # note\nfrom t"),
        "select\n    `a b`,\n    \"x\" # note\nfrom t"
    );
    let sqlite = |sql| with(sql, Dialect::Sqlite, &Scope::Document);
    assert_eq!(sqlite("select [a b] from t"), "select [a b]\nfrom t");
}

#[test]
fn tabs_and_indent_width() {
    let tabs = format(
        "select a, b from t",
        Some(Dialect::Postgres),
        &Indent::new(4, false),
        &Scope::Document,
    )
    .unwrap();
    assert_eq!(
        apply("select a, b from t", &tabs),
        "select\n\ta,\n\tb\nfrom t"
    );
    let two = format(
        "select a, b from t",
        Some(Dialect::Postgres),
        &Indent::new(2, true),
        &Scope::Document,
    )
    .unwrap();
    assert_eq!(
        apply("select a, b from t", &two),
        "select\n  a,\n  b\nfrom t"
    );
    assert_eq!(Indent::new(0, true), Indent::new(1, true));
}

#[test]
fn ranges_and_statements_touch_only_their_statements() {
    let sql = "select a,b from t;\n\n\n  select c,d from u ;  select 1 from v";
    // The second statement keeps its indentation; the others stay as they are.
    let second = sql.find("select c").unwrap();
    assert_eq!(
        with(sql, Dialect::Postgres, &Scope::Statement(second + 3)),
        "select a,b from t;\n\n\n  select\n      c,\n      d\n  from u;  select 1 from v"
    );
    assert_eq!(
        with(sql, Dialect::Postgres, &Scope::Range(second..second)),
        with(sql, Dialect::Postgres, &Scope::Statement(second))
    );
    assert_eq!(
        with(sql, Dialect::Postgres, &Scope::Range(0..second + 1)),
        "select\n    a,\n    b\nfrom t;\n\n\n  select\n      c,\n      d\n  from u;  select 1 from v"
    );
    // Between statements: nothing to format.
    assert_eq!(with(sql, Dialect::Postgres, &Scope::Range(19..20)), sql);
}

#[test]
fn edits_replace_whitespace_only() {
    let sql = "select a,b from t";
    let edits = format(
        sql,
        Some(Dialect::Postgres),
        &Indent::new(4, true),
        &Scope::Document,
    )
    .unwrap();
    for edit in &edits {
        assert!(sql[edit.range.clone()].chars().all(char::is_whitespace));
        assert!(edit.text.chars().all(char::is_whitespace));
    }
    assert_eq!(
        edits,
        [
            Edit {
                range: 6..7,
                text: "\n    ".into()
            },
            Edit {
                range: 9..9,
                text: "\n    ".into()
            },
            Edit {
                range: 10..11,
                text: "\n".into()
            },
        ]
    );
    // Already formatted: no edits.
    assert_eq!(
        format(
            "select a\nfrom t\n",
            Some(Dialect::Postgres),
            &Indent::new(4, true),
            &Scope::Document
        ),
        Some(vec![])
    );
    assert_eq!(fmt("  \n "), "  \n ");
}

#[test]
fn checks_that_only_whitespace_changed() {
    let sql = "select 1 - -1";
    let pg = &[Dialect::Postgres];
    assert!(unchanged(sql, "select\n1 -  -1", pg));
    // Joining `-` and `-` makes a comment.
    assert!(!unchanged(sql, "select 1 --1", pg));
    assert!(!unchanged(sql, "select 1 - -2", pg));
    // Spaces kept where there were some: `-` and `-` never join.
    assert_eq!(fmt("select 1 -\n-1 from t"), "select 1 - -1\nfrom t");
    // A line comment always ends its line.
    check("select a -- x\nfrom t", "select a -- x\nfrom t");
}

#[test]
fn locating_statements_and_indentation_helpers() {
    assert_eq!(line_indent("a\n  b", 4), "  ");
    assert_eq!(line_indent("a b", 2), "");
    assert_eq!(breaks("\n"), "\n");
    assert_eq!(breaks("\n \n\n"), "\n\n");
}

#[test]
fn odd_input_formats_safely_and_stably() {
    let seed = include_str!("../../../../testdata/demo/seed.sql");
    let odd = [
        seed,
        "select 'open",
        "select a from t where (",
        "select ) from t",
        "select case when a then 1 from t",
        "select /* open",
        "select a, from t",
        "select , a from t",
        "with",
        "select\n\n\n-- c\n\n\n",
        "select a from t where x = 'a''b' and y = e'\\'' and z = $$ a  b $$",
        "select\ta\r\n,\tb\r\nfrom t",
        "update t set a = (select max(b) from u where u.id = t.id) where exists (select 1 from v)",
        "delete from t using u where t.id = u.id returning t.*",
        "insert into t (a) values ((select 1)), (2)",
        "select * from a natural join b inner join c on true full outer join d on false",
        "select a from t window w as (partition by b order by c) fetch first 1 rows only",
        "values (1, 2), (3, 4)",
        "select 1 intersect select 2 except select 3",
        "select a into x from t",
        "select ä, '😀' from \"tä\"",
    ];
    for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
        for sql in odd {
            let once = with(sql, dialect, &Scope::Document);
            assert!(unchanged(sql, &once, &[dialect]), "{dialect:?}: {sql}");
            assert_eq!(
                with(&once, dialect, &Scope::Document),
                once,
                "{dialect:?}: {sql}"
            );
        }
    }
}

#[test]
fn with_starts_a_clause_only_at_the_start_of_a_query() {
    check(
        "select a::timestamp with time zone, b from t",
        "select\n    a::timestamp with time zone,\n    b\nfrom t",
    );
    check(
        "select * from unnest(x) with ordinality as u(v, n)",
        "select *\nfrom unnest(x) with ordinality as u(v, n)",
    );
    check(
        "select a, count(*) from t group by a with rollup",
        "select\n    a,\n    count(*)\nfrom t\ngroup by a with rollup",
    );
}

#[test]
fn unicode_spaces_belong_to_names() {
    let sql = "select a\u{a0}b, c from t";
    let formatted = with(sql, Dialect::Sqlite, &Scope::Document);
    assert_eq!(formatted, "select\n    a\u{a0}b,\n    c\nfrom t");
}

#[test]
fn unknown_dialects_keep_every_reading() {
    let unknown = |sql: &str| {
        let edits = format(sql, None, &Indent::new(4, true), &Scope::Document).expect("formats");
        apply(sql, &edits)
    };
    // MySQL reads one string, PostgreSQL ends it at `\'`: left as it is.
    let mysql = "select 'a\\'  b', c from t;";
    assert_eq!(unknown(mysql), mysql);
    // Readable the same everywhere: laid out.
    assert_eq!(
        unknown("select a, b from t"),
        "select\n    a,\n    b\nfrom t"
    );
    // One ambiguous statement keeps its layout, the others are laid out.
    assert_eq!(
        unknown("select a, b from t;\nselect \"x  y\", `p  q` from t;"),
        "select\n    a,\n    b\nfrom t;\nselect \"x  y\", `p  q` from t;"
    );
}
