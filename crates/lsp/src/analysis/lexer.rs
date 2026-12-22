//! A forgiving SQL tokenizer: never fails, unterminated strings and comments run to
//! the end. Whitespace is dropped; comments too, except for the formatter
//! ([`tokenize_layout`]).

use querymoon_db::split::Dialect;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A bare word: keyword or identifier.
    Word,
    /// A quoted identifier (`"x"`; in SQLite also `` `x` `` / `[x]`; in MySQL
    /// only `` `x` ``).
    Quoted,
    /// A string or number literal, or a parameter.
    Literal,
    Dot,
    Comma,
    Open,
    Close,
    Semicolon,
    /// Any other operator or symbol.
    Symbol,
    /// A `--` (MySQL also `#`) comment, without its line break.
    LineComment,
    /// A `/* ... */` comment.
    BlockComment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
    /// The name for words and quoted identifiers (quotes removed), else the text.
    pub text: String,
}

impl Token {
    /// A name (bare or quoted identifier).
    #[must_use]
    pub fn is_name(&self) -> bool {
        matches!(self.kind, Kind::Word | Kind::Quoted)
    }

    /// A bare word equal to `keyword` (case-insensitive).
    #[must_use]
    pub fn is(&self, keyword: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(keyword)
    }
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Part of a name when laying out: like the databases (and the statement
/// splitter), any non-ASCII character, Unicode spaces such as U+00A0 included.
fn layout_ident_char(c: char) -> bool {
    ident_char(c) || !c.is_ascii()
}

/// The end (char index) and name of a quoted identifier opening at `i`;
/// doubled quotes escape, except in `[...]`.
fn quoted_name(chars: &[(usize, char)], i: usize) -> (usize, String) {
    let close = if chars[i].1 == '[' { ']' } else { chars[i].1 };
    let mut j = i + 1;
    let mut name = String::new();
    while j < chars.len() {
        if chars[j].1 == close {
            if close != ']' && chars.get(j + 1).map(|p| p.1) == Some(close) {
                name.push(close);
                j += 2;
                continue;
            }
            return (j + 1, name);
        }
        name.push(chars[j].1);
        j += 1;
    }
    (j, name)
}

/// The end (char index) of a string opening at `i`: doubled quotes escape, and
/// with `backslash` (MySQL, PostgreSQL `E'...'`) a backslash escapes the next character.
fn string_end(chars: &[(usize, char)], i: usize, backslash: bool) -> usize {
    let quote = chars[i].1;
    let mut j = i + 1;
    while j < chars.len() {
        if backslash && chars[j].1 == '\\' {
            j += 2;
        } else if chars[j].1 == quote {
            if chars.get(j + 1).map(|p| p.1) != Some(quote) {
                return j + 1;
            }
            j += 2;
        } else {
            j += 1;
        }
    }
    chars.len()
}

/// The end (char index) of a PostgreSQL dollar-quoted string opening at `i`
/// (`$$...$$`, `$tag$...$tag$`), or `None` if no tag opens there (`$1` is a
/// parameter).
fn dollar_quoted_end(chars: &[(usize, char)], i: usize) -> Option<usize> {
    let mut j = i + 1;
    if chars.get(j).is_some_and(|p| p.1.is_ascii_digit()) {
        return None;
    }
    while j < chars.len()
        && chars[j].1 != '$'
        && (chars[j].1.is_alphanumeric() || chars[j].1 == '_')
    {
        j += 1;
    }
    if chars.get(j).map(|p| p.1) != Some('$') {
        return None;
    }
    let tag: Vec<char> = chars[i..=j].iter().map(|p| p.1).collect();
    let body = j + 1;
    Some(
        (body..chars.len())
            .find(|&k| {
                chars.len() - k >= tag.len()
                    && chars[k..k + tag.len()]
                        .iter()
                        .map(|p| p.1)
                        .eq(tag.iter().copied())
            })
            .map_or(chars.len(), |k| k + tag.len()),
    )
}

/// The end (char index) of a block comment opening at `i`; PostgreSQL nests them
/// when `nested`.
fn block_comment_end(chars: &[(usize, char)], i: usize, nested: bool) -> usize {
    let mut depth = 0;
    let mut j = i;
    while j < chars.len() {
        let next = chars.get(j + 1).map(|p| p.1);
        if chars[j].1 == '/' && next == Some('*') && (nested || depth == 0) {
            depth += 1;
            j += 2;
        } else if chars[j].1 == '*' && next == Some('/') {
            depth -= 1;
            j += 2;
            if depth == 0 {
                return j;
            }
        } else {
            j += 1;
        }
    }
    chars.len()
}

/// The end (char index) and kind of a comment starting at `i`, if one does: `--`
/// (in MySQL only before whitespace), MySQL's `#`, and `/* ... */` (nested in
/// PostgreSQL when laying out).
fn comment_at(
    chars: &[(usize, char)],
    i: usize,
    dialect: Dialect,
    layout: bool,
) -> Option<(usize, Kind)> {
    let mysql = dialect == Dialect::Mysql;
    let c = chars[i].1;
    let next = chars.get(i + 1).map(|p| p.1);
    if (c == '-'
        && next == Some('-')
        && (!mysql || chars.get(i + 2).is_none_or(|p| p.1.is_whitespace())))
        || (mysql && c == '#')
    {
        let end = (i..chars.len())
            .find(|&j| chars[j].1 == '\n')
            .unwrap_or(chars.len());
        Some((end, Kind::LineComment))
    } else if c == '/' && next == Some('*') {
        let nested = layout && dialect == Dialect::Postgres;
        Some((block_comment_end(chars, i, nested), Kind::BlockComment))
    } else {
        None
    }
}

/// Tokenizes `sql` with the quoting and comment rules of `dialect`: SQLite
/// quotes names with `[x]` and backticks too; MySQL quotes them with backticks
/// only, `"..."` is a string there, strings take backslash escapes, and `#`
/// starts a comment. PostgreSQL escape strings (`E'...'`) take backslash escapes.
/// Comments are dropped.
#[must_use]
pub fn tokenize(sql: &str, dialect: Dialect) -> Vec<Token> {
    scan(sql, dialect, false)
}

/// Like [`tokenize`], but for laying out text: keeps comments as tokens, and in
/// PostgreSQL reads dollar-quoted strings (`$$...$$`) as one literal and nests
/// block comments, so nothing inside them is ever taken apart.
#[must_use]
pub fn tokenize_layout(sql: &str, dialect: Dialect) -> Vec<Token> {
    scan(sql, dialect, true)
}

/// A test on one character.
type CharClass = fn(char) -> bool;

fn scan(sql: &str, dialect: Dialect, layout: bool) -> Vec<Token> {
    let mysql = dialect == Dialect::Mysql;
    let postgres = dialect == Dialect::Postgres;
    let brackets_quote = dialect == Dialect::Sqlite;
    let mut tokens = Vec::new();
    let chars: Vec<(usize, char)> = sql.char_indices().collect();
    let end_of = |i: usize| chars.get(i).map_or(sql.len(), |&(at, _)| at);
    // Laying out must not split what the database reads as one name, so only
    // ASCII whitespace separates there.
    let (is_space, is_ident): (CharClass, CharClass) = if layout {
        (|c: char| c.is_ascii_whitespace(), layout_ident_char)
    } else {
        (char::is_whitespace, ident_char)
    };
    let mut i = 0;
    while i < chars.len() {
        let (start, c) = chars[i];
        let next = chars.get(i + 1).map(|&(_, n)| n);
        let push = |tokens: &mut Vec<Token>, kind, j: usize, text: String| {
            tokens.push(Token {
                kind,
                range: start..end_of(j),
                text,
            });
        };
        if is_space(c) {
            i += 1;
        } else if let Some((j, kind)) = comment_at(&chars, i, dialect, layout) {
            if layout {
                push(&mut tokens, kind, j, sql[start..end_of(j)].to_owned());
            }
            i = j;
        } else if layout
            && postgres
            && c == '$'
            && let Some(j) = dollar_quoted_end(&chars, i)
        {
            push(
                &mut tokens,
                Kind::Literal,
                j,
                sql[start..end_of(j)].to_owned(),
            );
            i = j;
        } else if (c == '"' && !mysql)
            || (c == '`' && dialect != Dialect::Postgres)
            || (brackets_quote && c == '[')
        {
            let (j, name) = quoted_name(&chars, i);
            push(&mut tokens, Kind::Quoted, j, name);
            i = j;
        } else if c == '\'' || c == '"' {
            let j = string_end(&chars, i, mysql);
            push(
                &mut tokens,
                Kind::Literal,
                j,
                sql[start..end_of(j)].to_owned(),
            );
            i = j;
        } else if dialect == Dialect::Postgres && matches!(c, 'e' | 'E') && next == Some('\'') {
            let j = string_end(&chars, i + 1, true);
            push(
                &mut tokens,
                Kind::Literal,
                j,
                sql[start..end_of(j)].to_owned(),
            );
            i = j;
        } else if c.is_ascii_digit() {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].1.is_ascii_alphanumeric() || chars[j].1 == '.') {
                j += 1;
            }
            push(
                &mut tokens,
                Kind::Literal,
                j,
                sql[start..end_of(j)].to_owned(),
            );
            i = j;
        } else if is_ident(c) {
            let mut j = i + 1;
            while j < chars.len() && is_ident(chars[j].1) {
                j += 1;
            }
            push(&mut tokens, Kind::Word, j, sql[start..end_of(j)].to_owned());
            i = j;
        } else {
            let kind = match c {
                '.' => Kind::Dot,
                ',' => Kind::Comma,
                '(' => Kind::Open,
                ')' => Kind::Close,
                ';' => Kind::Semicolon,
                _ => Kind::Symbol,
            };
            push(&mut tokens, kind, i + 1, c.to_string());
            i += 1;
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(sql: &str) -> Vec<(Kind, String)> {
        tokenize(sql, Dialect::Sqlite)
            .into_iter()
            .map(|t| (t.kind, t.text))
            .collect()
    }

    #[test]
    fn tokenizes_names_literals_and_symbols() {
        assert_eq!(
            kinds("select u.\"Full Name\", 'it''s', 42 from [t] -- x\n/* y */ ;"),
            [
                (Kind::Word, "select".into()),
                (Kind::Word, "u".into()),
                (Kind::Dot, ".".into()),
                (Kind::Quoted, "Full Name".into()),
                (Kind::Comma, ",".into()),
                (Kind::Literal, "'it''s'".into()),
                (Kind::Comma, ",".into()),
                (Kind::Literal, "42".into()),
                (Kind::Word, "from".into()),
                (Kind::Quoted, "t".into()),
                (Kind::Semicolon, ";".into()),
            ]
        );
    }

    #[test]
    fn records_byte_ranges_and_tolerates_unterminated_input() {
        let tokens = tokenize("ä.b 'open", Dialect::Postgres);
        assert_eq!(tokens[0].range, 0..2);
        assert_eq!(tokens[1].kind, Kind::Dot);
        assert_eq!(tokens[2].range, 3..4);
        assert_eq!(tokens[3].kind, Kind::Literal);
        assert_eq!(tokens[3].range.end, "ä.b 'open".len());
        assert_eq!(
            kinds("\"unterminated"),
            [(Kind::Quoted, "unterminated".into())]
        );
        assert_eq!(kinds("/* open"), []);
        // Brackets are not quotes in PostgreSQL.
        assert_eq!(tokenize("[a]", Dialect::Postgres)[0].kind, Kind::Symbol);
        assert!(tokenize("x", Dialect::Postgres)[0].is("X"));
        assert!(tokenize("\"x\"", Dialect::Postgres)[0].is_name());
        assert!(!tokenize("\"select\"", Dialect::Postgres)[0].is("select"));
    }

    #[test]
    fn mysql_quotes_comments_and_escapes() {
        let tokens: Vec<(Kind, String)> = tokenize(
            "select `a``b`, \"it\\\"s\", 'x\\'y', 1--1 # note\n-- dash\n[c]",
            Dialect::Mysql,
        )
        .into_iter()
        .map(|t| (t.kind, t.text))
        .collect();
        assert_eq!(
            tokens,
            [
                (Kind::Word, "select".into()),
                (Kind::Quoted, "a`b".into()),
                (Kind::Comma, ",".into()),
                (Kind::Literal, "\"it\\\"s\"".into()),
                (Kind::Comma, ",".into()),
                (Kind::Literal, "'x\\'y'".into()),
                (Kind::Comma, ",".into()),
                (Kind::Literal, "1".into()),
                (Kind::Symbol, "-".into()),
                (Kind::Symbol, "-".into()),
                (Kind::Literal, "1".into()),
                (Kind::Symbol, "[".into()),
                (Kind::Word, "c".into()),
                (Kind::Symbol, "]".into()),
            ]
        );
        // A trailing backslash does not run past the end.
        assert_eq!(tokenize("'a\\", Dialect::Mysql)[0].range, 0..3);
        // Backticks are no quotes in PostgreSQL.
        assert_eq!(tokenize("`a`", Dialect::Postgres)[0].kind, Kind::Symbol);
    }

    #[test]
    fn postgres_escape_strings_take_backslash_escapes() {
        let pg = |sql| -> Vec<(Kind, String)> {
            tokenize(sql, Dialect::Postgres)
                .into_iter()
                .map(|t| (t.kind, t.text))
                .collect()
        };
        assert_eq!(
            pg(r"select E'it\'s', e'a\\', x from users where "),
            [
                (Kind::Word, "select".into()),
                (Kind::Literal, r"E'it\'s'".into()),
                (Kind::Comma, ",".into()),
                (Kind::Literal, r"e'a\\'".into()),
                (Kind::Comma, ",".into()),
                (Kind::Word, "x".into()),
                (Kind::Word, "from".into()),
                (Kind::Word, "users".into()),
                (Kind::Word, "where".into()),
            ]
        );
        // Doubled quotes still escape inside an escape string.
        assert_eq!(pg("E'a''b'"), [(Kind::Literal, "E'a''b'".into())]);
        // Plain strings keep standard behaviour: the backslash is literal.
        assert_eq!(
            pg(r"'a\', b"),
            [
                (Kind::Literal, r"'a\'".into()),
                (Kind::Comma, ",".into()),
                (Kind::Word, "b".into()),
            ]
        );
        // Only a standalone E prefixes: `name'...'` is a word and a plain string.
        assert_eq!(
            pg(r"type'a\'"),
            [(Kind::Word, "type".into()), (Kind::Literal, r"'a\'".into()),]
        );
        // Unterminated escape strings run to the end, a trailing backslash too.
        assert_eq!(tokenize(r"E'a\", Dialect::Postgres)[0].range, 0..4);
        // Other dialects have no escape strings.
        assert_eq!(
            kinds(r"E'a\'"),
            [(Kind::Word, "E".into()), (Kind::Literal, r"'a\'".into())]
        );
    }

    #[test]
    fn layout_keeps_comments_and_reads_dollar_quotes_whole() {
        let layout = |sql, dialect| -> Vec<(Kind, String)> {
            tokenize_layout(sql, dialect)
                .into_iter()
                .map(|t| (t.kind, t.text))
                .collect()
        };
        assert_eq!(
            layout("a -- x\n/* y */ b", Dialect::Sqlite),
            [
                (Kind::Word, "a".into()),
                (Kind::LineComment, "-- x".into()),
                (Kind::BlockComment, "/* y */".into()),
                (Kind::Word, "b".into()),
            ]
        );
        assert_eq!(
            layout("# m\nb", Dialect::Mysql)[0],
            (Kind::LineComment, "# m".into())
        );
        // PostgreSQL: dollar quotes are one literal; `$1` stays a parameter.
        assert_eq!(
            layout("as $f$ select 1; $x$ $f$ $1 $$a$$", Dialect::Postgres),
            [
                (Kind::Word, "as".into()),
                (Kind::Literal, "$f$ select 1; $x$ $f$".into()),
                (Kind::Word, "$1".into()),
                (Kind::Literal, "$$a$$".into()),
            ]
        );
        assert_eq!(
            layout("$$ open", Dialect::Postgres),
            [(Kind::Literal, "$$ open".into())]
        );
        // Not a tag: `$a b`.
        assert_eq!(layout("$a b", Dialect::Postgres)[0].1, "$a");
        // Nested block comments in PostgreSQL only.
        assert_eq!(
            layout("/* a /* b */ c */ d", Dialect::Postgres),
            [
                (Kind::BlockComment, "/* a /* b */ c */".into()),
                (Kind::Word, "d".into()),
            ]
        );
        assert_eq!(layout("/* a /* b */ c", Dialect::Sqlite)[1].1, "c");
        assert_eq!(layout("/* open", Dialect::Sqlite)[0].1, "/* open");
        // Only ASCII whitespace separates: U+00A0 is part of the name.
        assert_eq!(layout("a\u{a0}b c", Dialect::Sqlite)[0].1, "a\u{a0}b");
        assert_eq!(tokenize("a\u{a0}b", Dialect::Sqlite).len(), 2);
        // Analysis never sees comments, nor reads dollar quotes.
        assert_eq!(tokenize("$$ a $$", Dialect::Postgres)[1].text, "a");
    }
}
