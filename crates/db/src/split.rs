//! Splitting SQL text into statements, aware of the dialect's quoting and comment
//! rules. Positions are byte offsets into the input.

use serde::{Deserialize, Serialize};
use std::ops::Range;

/// The SQL dialect, which decides quoting rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Dialect {
    Postgres,
    /// MySQL and MariaDB.
    Mysql,
    Sqlite,
}

/// One statement: `range` covers its text without surrounding whitespace and
/// without the terminating `;`; `end` is where the statement ends including the
/// `;` (if any), used to decide whether a cursor is "in" the statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub range: Range<usize>,
    pub end: usize,
}

impl Statement {
    /// The statement's text in `source`.
    #[must_use]
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.range.clone()]
    }
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Lexer state shared by the splitter: walks the input and yields significant
/// bytes (outside strings and comments) and keywords.
struct Scanner<'a> {
    s: &'a [u8],
    dialect: Dialect,
}

/// What the scanner found at a position.
enum Token {
    /// A run of whitespace or a comment; skipped.
    Trivia,
    /// A string, quoted identifier or other atom that cannot contain `;`.
    Atom,
    /// A bare word (keyword or identifier).
    Word(Range<usize>),
    /// `;`
    Semicolon,
}

impl Scanner<'_> {
    /// Scans one token at `i`, returning it and the position after it.
    fn token(&self, i: usize) -> (Token, usize) {
        let s = self.s;
        let b = s[i];
        let next = s.get(i + 1).copied();
        match b {
            b';' => (Token::Semicolon, i + 1),
            b if b.is_ascii_whitespace() => {
                let mut j = i + 1;
                while j < s.len() && s[j].is_ascii_whitespace() {
                    j += 1;
                }
                (Token::Trivia, j)
            }
            // PostgreSQL and MySQL also skip a vertical tab, SQLite a byte order mark.
            b'\x0b' if self.dialect != Dialect::Sqlite => (Token::Trivia, i + 1),
            _ if self.dialect == Dialect::Sqlite && s[i..].starts_with("\u{feff}".as_bytes()) => {
                (Token::Trivia, i + 3)
            }
            // MySQL needs whitespace after `--` (`1--1` is arithmetic).
            b'-' if next == Some(b'-')
                && (self.dialect != Dialect::Mysql
                    || s.get(i + 2).is_none_or(u8::is_ascii_whitespace)) =>
            {
                let mut j = i + 2;
                while j < s.len() && s[j] != b'\n' {
                    j += 1;
                }
                (Token::Trivia, j)
            }
            b'#' if self.dialect == Dialect::Mysql => {
                let mut j = i + 1;
                while j < s.len() && s[j] != b'\n' {
                    j += 1;
                }
                (Token::Trivia, j)
            }
            // Keep MySQL and MariaDB executable comments and `/*+ ... */`
            // (optimizer hints): statement text, not comments.
            b'/' if next == Some(b'*')
                && self.dialect == Dialect::Mysql
                && (matches!(s.get(i + 2), Some(b'!' | b'+'))
                    || matches!(s.get(i + 2..i + 4), Some(b"M!" | b"m!"))) =>
            {
                (Token::Atom, self.block_comment(i))
            }
            b'/' if next == Some(b'*') => (Token::Trivia, self.block_comment(i)),
            // MySQL strings take backslash escapes (unless NO_BACKSLASH_ESCAPES).
            b'\'' => (
                Token::Atom,
                self.quoted(i, b'\'', self.dialect == Dialect::Mysql),
            ),
            b'"' => (
                Token::Atom,
                self.quoted(i, b'"', self.dialect == Dialect::Mysql),
            ),
            b'`' if self.dialect != Dialect::Postgres => (Token::Atom, self.quoted(i, b'`', false)),
            b'[' if self.dialect == Dialect::Sqlite => {
                let end = s[i + 1..]
                    .iter()
                    .position(|&c| c == b']')
                    .map_or(s.len(), |p| i + 1 + p + 1);
                (Token::Atom, end)
            }
            b'$' if self.dialect == Dialect::Postgres => match self.dollar_tag(i) {
                Some(tag_end) => (Token::Atom, self.dollar_body(i, tag_end)),
                None => (Token::Atom, i + 1),
            },
            b if is_ident(b) => {
                let mut j = i + 1;
                while j < s.len() && (is_ident(s[j]) || s[j] == b'$') {
                    j += 1;
                }
                // PostgreSQL escape strings: E'...' with backslash escapes.
                if self.dialect == Dialect::Postgres
                    && j == i + 1
                    && matches!(b, b'e' | b'E')
                    && s.get(j) == Some(&b'\'')
                {
                    return (Token::Atom, self.quoted(j, b'\'', true));
                }
                (Token::Word(i..j), j)
            }
            _ => (Token::Atom, i + 1),
        }
    }

    /// End of a quoted run starting at `i` (doubled quotes escape; with
    /// `backslash`, `\` escapes too). Unterminated runs end at the input's end.
    fn quoted(&self, i: usize, quote: u8, backslash: bool) -> usize {
        let s = self.s;
        let mut j = i + 1;
        while j < s.len() {
            match s[j] {
                b'\\' if backslash => j += 2,
                c if c == quote => {
                    if s.get(j + 1) == Some(&quote) {
                        j += 2;
                    } else {
                        return j + 1;
                    }
                }
                _ => j += 1,
            }
        }
        s.len()
    }

    /// End of a block comment starting at `i`; PostgreSQL nests them.
    fn block_comment(&self, i: usize) -> usize {
        let s = self.s;
        let nests = self.dialect == Dialect::Postgres;
        let mut depth = 1;
        let mut j = i + 2;
        while j < s.len() {
            if s[j] == b'*' && s.get(j + 1) == Some(&b'/') {
                depth -= 1;
                j += 2;
                if depth == 0 || !nests {
                    return j;
                }
            } else if nests && s[j] == b'/' && s.get(j + 1) == Some(&b'*') {
                depth += 1;
                j += 2;
            } else {
                j += 1;
            }
        }
        s.len()
    }

    /// If a dollar-quote tag (`$$` or `$tag$`) starts at `i`, the position after it.
    fn dollar_tag(&self, i: usize) -> Option<usize> {
        let s = self.s;
        let mut j = i + 1;
        if s.get(j).is_some_and(u8::is_ascii_digit) {
            return None; // $1 is a parameter.
        }
        while j < s.len() && is_ident(s[j]) {
            j += 1;
        }
        (s.get(j) == Some(&b'$')).then_some(j + 1)
    }

    /// End of a dollar-quoted body whose tag is `s[i..tag_end]`.
    fn dollar_body(&self, i: usize, tag_end: usize) -> usize {
        let tag = &self.s[i..tag_end];
        self.s[tag_end..]
            .windows(tag.len())
            .position(|w| w == tag)
            .map_or(self.s.len(), |p| tag_end + p + tag.len())
    }
}

/// Tracks whether we are inside a compound body (`CREATE TRIGGER ... BEGIN ... END`
/// in SQLite, `BEGIN ATOMIC ... END` in PostgreSQL, `BEGIN ... END` of stored
/// programs in MySQL) where `;` does not end the statement.
#[derive(Default)]
struct Block {
    /// The first words of the statement, uppercased (enough to recognise it).
    head: Vec<String>,
    /// Statement is one that can have a body.
    compound: bool,
    depth: usize,
    previous: String,
    /// MySQL: an `END` whose next word decides what it closes (`END IF`,
    /// `END LOOP`, ... close constructs that are not counted).
    pending_end: bool,
}

impl Block {
    fn word(&mut self, word: &str, dialect: Dialect) {
        let upper = word.to_ascii_uppercase();
        if self.head.len() < 6 {
            self.head.push(upper.clone());
            self.compound = match dialect {
                Dialect::Sqlite => {
                    self.head.first().is_some_and(|w| w == "CREATE")
                        && self.head.iter().any(|w| w == "TRIGGER")
                }
                Dialect::Postgres => {
                    self.head.first().is_some_and(|w| w == "CREATE")
                        && self
                            .head
                            .iter()
                            .any(|w| w == "FUNCTION" || w == "PROCEDURE")
                }
                Dialect::Mysql => {
                    // MariaDB's anonymous block `BEGIN NOT ATOMIC ... END`: its
                    // `BEGIN` was the first word, so the body is open already.
                    let anonymous = self.head.first().is_some_and(|w| w == "BEGIN")
                        && self.head.get(1).is_some_and(|w| w == "NOT");
                    if anonymous && self.head.len() == 2 {
                        self.depth = 1;
                    }
                    anonymous
                        || self.head.first().is_some_and(|w| w == "CREATE")
                            && self.head.iter().any(|w| {
                                matches!(w.as_str(), "FUNCTION" | "PROCEDURE" | "TRIGGER" | "EVENT")
                            })
                }
            };
        }
        if self.compound && dialect == Dialect::Mysql {
            if std::mem::take(&mut self.pending_end) {
                if !matches!(upper.as_str(), "IF" | "LOOP" | "WHILE" | "REPEAT") {
                    self.depth = self.depth.saturating_sub(1);
                }
            } else if upper == "BEGIN" || (self.depth > 0 && upper == "CASE") {
                self.depth += 1;
            } else if upper == "END" && self.depth > 0 {
                self.pending_end = true;
            }
        } else if self.compound {
            let opens = match dialect {
                Dialect::Sqlite => upper == "BEGIN" || (self.depth > 0 && upper == "CASE"),
                Dialect::Postgres | Dialect::Mysql => {
                    (upper == "ATOMIC" && self.previous == "BEGIN")
                        || (self.depth > 0 && upper == "CASE")
                }
            };
            if opens {
                self.depth += 1;
            } else if upper == "END" && self.depth > 0 {
                self.depth -= 1;
            }
        }
        self.previous = upper;
    }

    /// Whether the statement is inside a body at a `;` (a pending MySQL `END`
    /// closes its block first).
    fn open_at_semicolon(&mut self) -> bool {
        if std::mem::take(&mut self.pending_end) {
            self.depth = self.depth.saturating_sub(1);
        }
        self.depth > 0
    }
}

/// Splits `sql` into statements. Empty statements and statements that consist only
/// of comments are dropped.
#[must_use]
pub fn split(sql: &str, dialect: Dialect) -> Vec<Statement> {
    let scanner = Scanner {
        s: sql.as_bytes(),
        dialect,
    };
    let mut statements = Vec::new();
    let mut start: Option<usize> = None; // First significant byte of the current statement.
    let mut last = 0; // End of the last significant token.
    let mut block = Block::default();
    let mut i = 0;
    while i < sql.len() {
        let (token, next) = scanner.token(i);
        match token {
            Token::Trivia => {}
            Token::Semicolon if !block.open_at_semicolon() => {
                if let Some(s) = start.take() {
                    statements.push(Statement {
                        range: s..last,
                        end: next,
                    });
                }
                block = Block::default();
            }
            Token::Semicolon => last = next,
            Token::Atom => {
                start.get_or_insert(i);
                last = next;
            }
            Token::Word(range) => {
                start.get_or_insert(i);
                last = next;
                block.word(&sql[range], dialect);
            }
        }
        i = next;
    }
    if let Some(s) = start {
        statements.push(Statement {
            range: s..last,
            end: last,
        });
    }
    statements
}

/// End of comments starting on the same line after a statement delimiter.
/// A block comment may span lines and, on PostgreSQL, contain nested comments.
#[must_use]
pub fn trailing_comment_end(gap: &str, dialect: Dialect) -> usize {
    let scanner = Scanner {
        s: gap.as_bytes(),
        dialect,
    };
    let mut end = 0;
    while end < gap.len() {
        let start = gap.len() - gap[end..].trim_start_matches([' ', '\t']).len();
        if start == gap.len() || gap.as_bytes()[start].is_ascii_whitespace() {
            break;
        }
        let (token, next) = scanner.token(start);
        if !matches!(token, Token::Trivia) {
            break;
        }
        end = next;
    }
    end
}

fn mysql_tokens(sql: &str) -> impl Iterator<Item = &str> {
    let scanner = Scanner {
        s: sql.as_bytes(),
        dialect: Dialect::Mysql,
    };
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < sql.len() {
            let start = i;
            let (token, next) = scanner.token(i);
            i = next;
            if !matches!(token, Token::Trivia) {
                return Some(&sql[start..next]);
            }
        }
        None
    })
}

fn mysql_identifier(text: &str) -> Option<String> {
    let quote = text.chars().next()?;
    if matches!(quote, '`' | '"') {
        let name = text.strip_prefix(quote)?.strip_suffix(quote)?;
        Some(name.replace(&format!("{quote}{quote}"), &quote.to_string()))
    } else {
        is_ident(text.as_bytes()[0]).then(|| text.to_owned())
    }
}

/// Update history's database after a successful command. A version guard
/// can make a command a no-op, so a conditional USE has no known target.
pub(crate) fn update_mysql_database(sql: &str, database: &mut Option<String>) {
    let mut tokens = mysql_tokens(sql).filter(|token| !token.starts_with("/*+"));
    let Some(first) = tokens.next() else { return };
    let body = first
        .strip_prefix("/*!")
        .or_else(|| first.strip_prefix("/*M!"))
        .or_else(|| first.strip_prefix("/*m!"))
        .map(|body| {
            body.trim_end_matches("*/")
                .trim_start_matches(|c: char| c.is_ascii_digit())
        });
    // A comment can wrap just the command or the whole statement.
    let mut tokens = mysql_tokens(body.unwrap_or(first)).chain(tokens).peekable();
    let Some(command) = tokens.next() else { return };
    if command.eq_ignore_ascii_case("use") {
        *database = if body.is_some() {
            None
        } else {
            tokens.next().and_then(mysql_identifier)
        };
    } else if command.eq_ignore_ascii_case("drop")
        && tokens.next().is_some_and(|kind| {
            kind.eq_ignore_ascii_case("database") || kind.eq_ignore_ascii_case("schema")
        })
    {
        if tokens
            .next_if(|word| word.eq_ignore_ascii_case("if"))
            .is_some()
        {
            tokens.next(); // EXISTS
        }
        if let Some(target) = tokens.next().and_then(mysql_identifier)
            && database
                .as_ref()
                .is_some_and(|name| !name.eq_ignore_ascii_case(&target))
        {
            return;
        }
        *database = None;
    }
}

/// Whether a statement changes data, judged from its words (outside strings and
/// comments): it starts with `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `REPLACE` or
/// `UPSERT`, or it is a `WITH` query containing one of `INSERT`, `UPDATE`,
/// `DELETE`, `MERGE` (a data-modifying CTE; `FOR UPDATE` / `FOR NO KEY UPDATE`
/// row locks do not count). A false positive only means the result is read to
/// completion instead of page by page.
#[must_use]
pub fn modifies_data(sql: &str, dialect: Dialect) -> bool {
    let words: Vec<String> = significant(sql, dialect)
        .into_iter()
        .filter_map(|t| match t {
            Sig::Word(w) => Some(w),
            _ => None,
        })
        .collect();
    let Some(first) = words.first() else {
        return false;
    };
    match first.as_str() {
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE" | "UPSERT" => true,
        "WITH" => words.iter().enumerate().any(|(i, w)| match w.as_str() {
            "INSERT" | "DELETE" | "MERGE" => true,
            // `FOR UPDATE` and `FOR NO KEY UPDATE` lock rows, they do not change them.
            "UPDATE" => !matches!(
                words.get(i.wrapping_sub(1)).map(String::as_str),
                Some("FOR" | "KEY")
            ),
            _ => false,
        }),
        _ => false,
    }
}

/// A significant token for classifying a statement.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Sig {
    /// A bare word, upper-cased.
    Word(String),
    /// A single punctuation byte outside strings (`(`, `=`, ...).
    Punct(u8),
    /// A string, quoted identifier or similar.
    Other,
    Semicolon,
}

/// Where a statement updates or deletes rows without a `WHERE` of its own: byte
/// offsets of the `UPDATE` and `DELETE` words, including those of data-modifying
/// CTEs and of an `EXPLAIN ANALYZE`, which executes its statement. Any `WHERE`
/// counts (`WHERE true`), but not one of a subquery. Statements that other code
/// runs (functions, procedures, dynamic SQL) are not seen.
#[must_use]
pub fn unfiltered_writes(sql: &str, dialect: Dialect) -> Vec<usize> {
    let tokens = located(sql, dialect);
    let is_comment = |at: usize| dialect == Dialect::Mysql && sql[at..].starts_with("/*");
    let (comments, plain): (Vec<_>, Vec<_>) =
        tokens.iter().cloned().partition(|(_, at)| is_comment(*at));
    let mut found = find_unfiltered(&plain, &[], dialect);
    // Whether the server runs the SQL in `/*!50000 ... */` depends on its
    // version, so a write counts both with and without it.
    if !comments.is_empty() {
        let mut optional = Vec::new();
        let mut expanded = Vec::new();
        for (token, at) in tokens {
            if is_comment(at) {
                let inner = executable_comment(sql, at);
                expanded.extend(
                    located(&sql[inner.clone()], dialect)
                        .into_iter()
                        .map(|(token, i)| (token, inner.start + i)),
                );
                optional.push(inner);
            } else {
                expanded.push((token, at));
            }
        }
        found.extend(find_unfiltered(&expanded, &optional, dialect));
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// Whether a word is digits (`1_000`).
fn is_number(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_digit())
        && word.bytes().all(|b| b.is_ascii_digit() || b == b'_')
}

/// The SQL in the MySQL or MariaDB comment at `at` that the server may run;
/// empty for an optimizer hint.
fn executable_comment(sql: &str, at: usize) -> Range<usize> {
    let text = &sql[at..];
    let Some(inner) = ["/*!", "/*M!", "/*m!"]
        .iter()
        .find_map(|start| text.strip_prefix(start))
    else {
        return at..at;
    };
    let inner = inner.trim_start_matches(|c: char| c.is_ascii_digit());
    let start = sql.len() - inner.len();
    start..start + inner.find("*/").unwrap_or(inner.len())
}

/// Parenthesis depth of each token; parentheses have the depth around them.
fn depths(tokens: &[(Sig, usize)]) -> Vec<usize> {
    let mut depth = 0_usize;
    tokens
        .iter()
        .map(|(token, _)| {
            if *token == Sig::Punct(b')') {
                depth = depth.saturating_sub(1);
            }
            let here = depth;
            if *token == Sig::Punct(b'(') {
                depth += 1;
            }
            here
        })
        .collect()
}

/// [`unfiltered_writes`] in the tokens of a statement. The server may skip the
/// SQL in the ranges `optional`: a `WHERE` there only counts for a write in the
/// same range.
fn find_unfiltered(
    tokens: &[(Sig, usize)],
    optional: &[Range<usize>],
    dialect: Dialect,
) -> Vec<usize> {
    let word = |i: usize| match tokens.get(i) {
        Some((Sig::Word(w), _)) => w.as_str(),
        _ => "",
    };
    let is_punct = |i: usize, b: u8| matches!(tokens.get(i), Some((Sig::Punct(p), _)) if *p == b);
    let depths = &depths(tokens);
    // The tokens from `from` to the end of the parenthesis around it.
    let scope = |from: usize| {
        (from..tokens.len())
            .take_while(move |&i| depths[i] >= depths[from])
            .filter(move |&i| depths[i] == depths[from])
    };
    // The main word of the statement at `from`, after its CTEs.
    let verb = |from: usize| {
        scope(from).find(|&i| {
            matches!(
                word(i),
                "SELECT"
                    | "INSERT"
                    | "UPDATE"
                    | "DELETE"
                    | "MERGE"
                    | "REPLACE"
                    | "VALUES"
                    | "TABLE"
            )
            // Not the name of a CTE.
            && !(i > 0 && (is_punct(i - 1, b',') || matches!(word(i - 1), "WITH" | "RECURSIVE")))
        })
    };
    let mut start = 0;
    // MariaDB: `SET STATEMENT variable = value FOR statement`.
    if dialect == Dialect::Mysql && word(0) == "SET" && word(1) == "STATEMENT" {
        let Some(at) = scope(0).find(|&i| word(i) == "FOR") else {
            return Vec::new();
        };
        start = at + 1;
    }
    if matches!(word(start), "EXPLAIN" | "DESCRIBE" | "DESC" | "ANALYZE") {
        let with = scope(start).find(|&i| word(i) == "WITH");
        // A query in parentheses, not EXPLAIN's options.
        let parenthesised = scope(start).find(|&i| {
            is_punct(i, b'(') && (is_punct(i + 1, b'(') || matches!(word(i + 1), "WITH" | "SELECT"))
        });
        let Some(body) = [with, verb(start), parenthesised]
            .into_iter()
            .flatten()
            .min()
        else {
            return Vec::new();
        };
        let executes = dialect != Dialect::Sqlite
            && (start..body).any(|i| {
                matches!(word(i), "ANALYZE" | "ANALYSE")
                    && !matches!(word(i + 1), "FALSE" | "OFF" | "0")
            });
        if !executes {
            return Vec::new();
        }
        start = body;
    }
    // The statement, and the bodies of its CTEs (`AS (`, `AS MATERIALIZED (`) or
    // `COPY (`, each of which may have CTEs of its own. Other definitions than
    // `CREATE TABLE ... AS` only store theirs.
    let stores = match word(start) {
        "CREATE" => !(1..=4).any(|i| word(start + i) == "TABLE"),
        "PREPARE" => true,
        _ => false,
    };
    let bodies = (start + 2..tokens.len()).filter(|&i| {
        !stores && is_punct(i - 1, b'(') && matches!(word(i - 2), "AS" | "MATERIALIZED" | "COPY")
    });
    // `:where`, `@where`, `$where` and `t.where` (but not `1. where`).
    let is_name = |i: usize| {
        i > 0
            && (b":@$".iter().any(|&b| is_punct(i - 1, b))
                || is_punct(i - 1, b'.') && !(i > 1 && is_number(word(i - 2))))
    };
    let is_where = |i: usize| {
        word(i) == "WHERE"
            && !is_name(i)
            // `a AS where`, where `AS` is no name itself (`@as`).
            && !(i > 0 && word(i - 1) == "AS" && !is_name(i - 1))
    };
    let counts = |i: usize, write: usize| {
        optional
            .iter()
            .find(|range| range.contains(&tokens[i].1))
            .is_none_or(|range| range.contains(&tokens[write].1))
    };
    std::iter::once(start)
        .chain(bodies)
        .filter_map(|body| match word(body) {
            "UPDATE" | "DELETE" => Some(body),
            "WITH" => verb(body).filter(|&i| matches!(word(i), "UPDATE" | "DELETE")),
            _ => None,
        })
        .filter(|&write| !scope(write).any(|i| is_where(i) && counts(i, write)))
        .map(|write| tokens[write].1)
        .collect()
}

fn significant(sql: &str, dialect: Dialect) -> Vec<Sig> {
    located(sql, dialect).into_iter().map(|(t, _)| t).collect()
}

/// The significant tokens of a statement with their byte offsets.
fn located(sql: &str, dialect: Dialect) -> Vec<(Sig, usize)> {
    let scanner = Scanner {
        s: sql.as_bytes(),
        dialect,
    };
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < sql.len() {
        let (token, next) = scanner.token(i);
        match token {
            Token::Trivia => {}
            Token::Word(range) => tokens.push((Sig::Word(sql[range].to_ascii_uppercase()), i)),
            Token::Atom if next == i + 1 => tokens.push((Sig::Punct(sql.as_bytes()[i]), i)),
            Token::Atom => tokens.push((Sig::Other, i)),
            Token::Semicolon => tokens.push((Sig::Semicolon, i)),
        }
        i = next;
    }
    tokens
}

/// A `COPY` statement's client-side stream, found by [`copy_stream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyStream {
    /// The byte range of the `STDIN` / `STDOUT` word.
    pub word: Range<usize>,
    /// `COPY ... FROM` (into a table) rather than `COPY ... TO`. The direction comes
    /// from the keyword: PostgreSQL accepts either stream word after either one.
    pub from: bool,
}

/// Where a PostgreSQL `COPY ... FROM STDIN` or `COPY ... TO STDOUT` names its
/// client-side stream (either word after either keyword), judged from
/// the words outside strings, comments and parentheses (the column list, a
/// `(query)` source, the options). Such a statement switches the connection into
/// the copy sub-protocol, which the client cannot run; `COPY` to or from a server
/// file or program is not affected. `None` for anything else.
#[must_use]
pub fn copy_stream(sql: &str, dialect: Dialect) -> Option<CopyStream> {
    if dialect != Dialect::Postgres {
        return None;
    }
    let scanner = Scanner {
        s: sql.as_bytes(),
        dialect,
    };
    let mut first = true;
    let mut depth = 0usize;
    // The previous significant token was `FROM` (`Some(true)`) or `TO`
    // (`Some(false)`) at the top level.
    let mut direction: Option<bool> = None;
    let mut i = 0;
    while i < sql.len() {
        let (token, next) = scanner.token(i);
        let i_was = i;
        i = next;
        let word = match token {
            Token::Trivia => continue,
            Token::Semicolon => return None,
            Token::Word(range) => Some(range),
            Token::Atom => {
                match sql.as_bytes()[i_was] {
                    b'(' if next == i_was + 1 => depth += 1,
                    b')' if next == i_was + 1 => depth = depth.saturating_sub(1),
                    _ => {}
                }
                None
            }
        };
        if std::mem::take(&mut first) {
            if !word.is_some_and(|w| sql[w].eq_ignore_ascii_case("COPY")) {
                return None;
            }
            continue;
        }
        let at_top = depth == 0;
        match (word, direction) {
            (Some(w), Some(from)) if at_top => {
                let name = &sql[w.clone()];
                return (name.eq_ignore_ascii_case("STDIN") || name.eq_ignore_ascii_case("STDOUT"))
                    .then_some(CopyStream { word: w, from });
            }
            (Some(w), None) if at_top => {
                let name = &sql[w];
                direction = if name.eq_ignore_ascii_case("FROM") {
                    Some(true)
                } else if name.eq_ignore_ascii_case("TO") {
                    Some(false)
                } else {
                    None
                };
            }
            _ => direction = None,
        }
    }
    None
}

/// SQLite pragmas that take an argument in parentheses and only read.
const READING_PRAGMAS: &[&str] = &[
    "TABLE_INFO",
    "TABLE_XINFO",
    "TABLE_LIST",
    "INDEX_INFO",
    "INDEX_XINFO",
    "INDEX_LIST",
    "FOREIGN_KEY_LIST",
    "FOREIGN_KEY_CHECK",
    "INTEGRITY_CHECK",
    "QUICK_CHECK",
];

/// SQLite pragmas that change something even without an argument.
const ACTING_PRAGMAS: &[&str] = &[
    "OPTIMIZE",
    "WAL_CHECKPOINT",
    "INCREMENTAL_VACUUM",
    "SHRINK_MEMORY",
];

/// Whether a statement only reads, judged from its words (outside strings and
/// comments), so it may safely run again (export, sorting): `SELECT` (without
/// `INTO`), `WITH` without a data-modifying part, `VALUES`, `TABLE`, `SHOW`,
/// `EXPLAIN` without `ANALYZE`, and `PRAGMA` reads (no `=`; arguments only for
/// known reading pragmas). Anything else, and more than one statement, is not.
/// Functions with side effects called from a query are not detected.
#[must_use]
pub fn read_only(sql: &str, dialect: Dialect) -> bool {
    let tokens = significant(sql, dialect);
    if tokens.contains(&Sig::Semicolon) {
        return false;
    }
    let has = |word: &str| {
        tokens
            .iter()
            .any(|t| matches!(t, Sig::Word(w) if w == word))
    };
    let Some(first) = tokens.iter().find_map(|t| match t {
        Sig::Punct(b'(') => None,
        Sig::Word(w) => Some(Some(w.as_str())),
        _ => Some(None),
    }) else {
        return false;
    };
    match first {
        Some("SELECT" | "WITH" | "VALUES" | "TABLE") => {
            !has("INTO") && !modifies_data(sql, dialect)
        }
        Some("SHOW") => dialect != Dialect::Sqlite,
        Some("DESCRIBE" | "DESC") => dialect == Dialect::Mysql,
        Some("EXPLAIN") => !has("ANALYZE") && !has("ANALYSE"),
        Some("PRAGMA") => {
            if tokens.contains(&Sig::Punct(b'=')) {
                return false;
            }
            let name = match tokens.iter().position(|t| *t == Sig::Punct(b'(')) {
                Some(open) => tokens[..open].iter().rev().find_map(|t| match t {
                    Sig::Word(w) => Some(w.as_str()),
                    _ => None,
                }),
                None => tokens.iter().rev().find_map(|t| match t {
                    Sig::Word(w) => Some(w.as_str()),
                    _ => None,
                }),
            };
            let with_argument = tokens.contains(&Sig::Punct(b'('));
            match name {
                Some(name) if with_argument => READING_PRAGMAS.contains(&name),
                Some(name) => name != "PRAGMA" && !ACTING_PRAGMAS.contains(&name),
                None => false,
            }
        }
        _ => false,
    }
}

/// Whether a statement only ends the open transaction by rolling it back:
/// `ROLLBACK`, with the dialect's optional noise word (`WORK` or `TRANSACTION`
/// on PostgreSQL, `WORK` on MySQL/MariaDB, `TRANSACTION` on SQLite), or
/// PostgreSQL's `ABORT` (likewise). Case, comments and trailing `;` do not
/// matter. Anything more is not: `ROLLBACK TO SAVEPOINT` keeps the transaction,
/// `ROLLBACK PREPARED` ends another one, `AND CHAIN` opens a new one, and a
/// second statement does more.
#[must_use]
pub fn plain_rollback(sql: &str, dialect: Dialect) -> bool {
    let tokens = significant(sql, dialect);
    let end = tokens
        .iter()
        .rposition(|t| *t != Sig::Semicolon)
        .map_or(0, |last| last + 1);
    let words: Option<Vec<&str>> = tokens[..end]
        .iter()
        .map(|t| match t {
            Sig::Word(w) => Some(w.as_str()),
            _ => None,
        })
        .collect();
    let Some(words) = words else {
        return false;
    };
    let noise = |word: &str| match dialect {
        Dialect::Postgres => matches!(word, "WORK" | "TRANSACTION"),
        Dialect::Mysql => word == "WORK",
        Dialect::Sqlite => word == "TRANSACTION",
    };
    match words.as_slice() {
        ["ROLLBACK"] => true,
        ["ABORT"] => dialect == Dialect::Postgres,
        ["ROLLBACK", word] => noise(word),
        ["ABORT", word] => dialect == Dialect::Postgres && noise(word),
        _ => false,
    }
}

#[allow(clippy::naive_bytecount)] // Statements are short; not worth a dependency.
fn line_of(sql: &str, offset: usize) -> usize {
    sql.as_bytes()[..offset.min(sql.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

/// The statement at byte `offset` (a cursor): the one containing it (up to and
/// including its `;`); otherwise one that ends earlier on the same line, or starts
/// later on the same line. `None` when the cursor is between statements on a line
/// of its own.
#[must_use]
pub fn statement_at(sql: &str, statements: &[Statement], offset: usize) -> Option<usize> {
    if let Some(i) = statements
        .iter()
        .position(|s| s.range.start <= offset && offset <= s.end)
    {
        return Some(i);
    }
    let line = line_of(sql, offset);
    statements
        .iter()
        .rposition(|s| s.end <= offset && line_of(sql, s.end) == line)
        .or_else(|| {
            statements
                .iter()
                .position(|s| s.range.start > offset && line_of(sql, s.range.start) == line)
        })
}

/// Why a statement cannot be planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unplannable {
    /// It contains text that could hide a second statement or a token from the
    /// checks (named for the user).
    Text(&'static str),
    /// Not a single statement of a kind the mode accepts.
    Statement,
}

/// Plans use the text protocol, so fail closed on embedded delimiters and
/// executable comments (including ones the splitter might hide). Analyze also
/// fails closed on backslashes and lone carriage returns, where the server's
/// quoting or line ends could differ from the scanner's and hide a word from
/// the read-only check. A plain estimate executes nothing, and with no `;` the
/// text is one statement, so those are allowed there. `\r\n` line ends
/// (`fileformat=dos`) are fine: both sides end a line at the `\n`.
pub(crate) fn plannable(sql: &str, dialect: Dialect, analyze: bool) -> Result<(), Unplannable> {
    if sql.contains(';') {
        return Err(Unplannable::Text("a semicolon"));
    }
    if sql.contains('\0') {
        return Err(Unplannable::Text("a NUL character"));
    }
    if dialect == Dialect::Mysql
        && (sql.contains("/*!") || sql.to_ascii_uppercase().contains("/*M!"))
    {
        return Err(Unplannable::Text("an executable comment"));
    }
    if analyze {
        if sql.contains('\\') {
            return Err(Unplannable::Text("a backslash"));
        }
        if sql
            .match_indices('\r')
            .any(|(i, _)| sql.as_bytes().get(i + 1) != Some(&b'\n'))
        {
            return Err(Unplannable::Text("a carriage return without a line feed"));
        }
    }
    let tokens = significant(sql, dialect);
    let Some(Sig::Word(head)) = tokens.first() else {
        return Err(Unplannable::Statement);
    };
    let accepted = if analyze {
        matches!(head.as_str(), "SELECT" | "WITH")
            && !tokens.iter().enumerate().any(|(i, token)| match token {
                // Both names can also introduce scalar string functions.
                Sig::Word(w) if w == "REPLACE" || (dialect == Dialect::Mysql && w == "INSERT") => {
                    tokens.get(i + 1) != Some(&Sig::Punct(b'('))
                }
                // FOR also specifies a length in SUBSTRING and OVERLAY.
                // Reject locking clauses and MariaDB's NEXT VALUE FOR sequence.
                Sig::Word(w) if w == "FOR" => {
                    matches!(tokens.get(i + 1), Some(Sig::Word(next)) if matches!(next.as_str(), "UPDATE" | "SHARE" | "NO" | "KEY"))
                        || matches!(&tokens[..i], [.., Sig::Word(a), Sig::Word(b)] if a == "NEXT" && b == "VALUE")
                }
                Sig::Word(w) => matches!(
                    w.as_str(),
                    "INSERT"
                        | "DELETE"
                        | "UPDATE"
                        | "MERGE"
                        | "UPSERT"
                        | "INTO"
                        | "LOCK"
                        | "NEXTVAL"
                        | "SETVAL"
                        | "OUTFILE"
                        | "DUMPFILE"
                ),
                // MySQL variables can be assigned in SELECT. PostgreSQL uses
                // @ in operators such as JSON containment (@>).
                Sig::Punct(b'@') => dialect == Dialect::Mysql,
                Sig::Semicolon => true,
                _ => false,
            })
    } else {
        matches!(
            head.as_str(),
            "SELECT"
                | "WITH"
                | "VALUES"
                | "TABLE"
                | "UPDATE"
                | "INSERT"
                | "DELETE"
                | "MERGE"
                | "REPLACE"
        )
    };
    if accepted {
        Ok(())
    } else {
        Err(Unplannable::Statement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str, dialect: Dialect) -> Vec<&str> {
        split(sql, dialect).iter().map(|s| s.text(sql)).collect()
    }

    #[test]
    fn mysql_history_tracks_database_commands() {
        let mut db = None;
        update_mysql_database("USE sales", &mut db);
        assert_eq!(db.as_deref(), Some("sales"));
        update_mysql_database("use /* note */ `My``DB`;", &mut db);
        for sql in [
            "DROP DATABASE other",
            "DROP TABLE users",
            "/*!40000 DROP TABLE users */",
            "/*!40000 DROP DATABASE other */",
            "/*! SELECT USER() */",
            "/*M!100100 SELECT 'use' */",
            "/*+ hint */ SELECT * FROM users",
        ] {
            update_mysql_database(sql, &mut db);
            assert_eq!(db.as_deref(), Some("My`DB"), "{sql}");
        }
        for sql in [
            "DROP DATABASE `My``DB`",
            "drop /* note */ schema if exists `My``DB`",
            "use /*! sales */",
            "/*!80000 USE sales */",
            "/*M!100100 use sales */",
        ] {
            db = Some("My`DB".into());
            update_mysql_database(sql, &mut db);
            assert_eq!(db, None, "{sql}");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One table of cases.
    fn finds_updates_and_deletes_without_their_own_where() {
        use Dialect::{Mysql, Postgres, Sqlite};
        let all = [Postgres, Mysql, Sqlite];
        // (dialects, sql, the words found by what follows them)
        let cases: &[(&[Dialect], &str, &[&str])] = &[
            (&all, "delete from t", &["delete from t"]),
            (&all, "UPDATE t SET a = 1", &["UPDATE t"]),
            (&all, "delete from t where id = 1", &[]),
            (&all, "update t set a = 1 where true", &[]),
            // Comments, strings and quoted names are no WHERE.
            (
                &all,
                "-- x\ndelete from t -- where id = 1",
                &["delete from t"],
            ),
            (&all, "update t set a = ' where '", &["update t"]),
            (&[Postgres, Sqlite], "delete from \"where\"", &["delete"]),
            // Only a WHERE of its own.
            (
                &all,
                "update t set a = (select b from u where u.id = 1)",
                &["update t"],
            ),
            (
                &all,
                "update t set a = (select b from u where u.id = 1) where id = 2",
                &[],
            ),
            (&all, "delete from t where id in (select id from u)", &[]),
            (
                &[Postgres, Sqlite],
                "delete from t returning (select 1 where true)",
                &["delete"],
            ),
            (&[Mysql], "delete from t limit 10", &["delete"]),
            (
                &[Mysql],
                "update t join u on t.id = u.id set t.a = u.a",
                &["update"],
            ),
            (
                &[Mysql],
                "delete t from t join u on t.id = u.id where u.a = 1",
                &[],
            ),
            (&[Sqlite], "update or replace t set a = 1", &["update"]),
            // CTEs: the statement after them, and their bodies.
            (
                &all,
                "with x as (select 1 where true) delete from t",
                &["delete from t"],
            ),
            (&all, "with x as (select 1) delete from t where a = 1", &[]),
            (
                &[Postgres],
                "with d as (delete from t returning *), u as materialized (update v set a = 1) \
                 select * from d where a = 1",
                &["delete from t", "update v"],
            ),
            (
                &[Postgres],
                "with d as (delete from t where a = 1) select * from d",
                &[],
            ),
            (
                &[Postgres],
                "with d as (delete from t where a = 1) update u set a = 1",
                &["update u"],
            ),
            (
                &all,
                "with a as (select 1), \u{e4} as (select 2) select 3 for update",
                &[],
            ),
            (
                &[Postgres],
                "with update as (select 1) select * from update",
                &[],
            ),
            (
                &[Postgres],
                "with a as (select 1), delete (x) as (select 2) select 3",
                &[],
            ),
            (
                &[Postgres],
                "copy (delete from t returning *) to stdout",
                &["delete"],
            ),
            // EXPLAIN runs its statement only with ANALYZE.
            (&all, "explain delete from t", &[]),
            (
                &[Postgres, Mysql],
                "explain analyze delete from t",
                &["delete"],
            ),
            (
                &[Postgres],
                "explain (analyze, buffers) update t set a = 1",
                &["update"],
            ),
            (&[Postgres], "explain (analyze off) delete from t", &[]),
            (
                &[Postgres],
                "explain analyze delete from t where a = 1",
                &[],
            ),
            (
                &[Postgres],
                "explain analyze with d as (delete from t) select 1",
                &["delete"],
            ),
            (&[Mysql], "analyze format=json delete from t", &["delete"]),
            // MariaDB's variables for one statement.
            (
                &[Mysql],
                "set statement max_statement_time = 60 for delete from t",
                &["delete from t"],
            ),
            (
                &[Mysql],
                "set statement a = (select 1), b = 2 for analyze update t set a = 1",
                &["update t"],
            ),
            (
                &[Mysql],
                "set statement a = 1 for delete from t where a = 1",
                &[],
            ),
            (
                &[Mysql],
                "set statement a = 1 for select * from t for update",
                &[],
            ),
            (&[Mysql], "set statement", &[]),
            (&all, "analyze t", &[]),
            // A body with CTEs of its own.
            (
                &[Postgres],
                "with d as (with x as (select 1 where true) delete from t returning *) \
                 select * from d where a = 1",
                &["delete from t"],
            ),
            (
                &[Postgres],
                "with d as (with x as (select 1) delete from t where a = 1) select 1",
                &[],
            ),
            (
                &[Postgres],
                "copy (with x as (select 1) delete from t returning *) to stdout",
                &["delete from t"],
            ),
            // Names that look like the keyword.
            (&all, "update t set a = :where", &["update"]),
            (&all, "update t set a = @where", &["update"]),
            (&[Sqlite], "update t set a = $where", &["update"]),
            (&all, "update t set a = :where where b = :where", &[]),
            (&all, "update t set a = t.where + 1", &["update"]),
            (
                &[Postgres],
                "delete from t returning a as where",
                &["delete"],
            ),
            (&all, "update t set a = 1. where id = 1", &[]),
            (&all, "update t set a = t1.where", &["update"]),
            (&all, "update t set a = @as where id = 1", &[]),
            (&all, "update t set a = t.as where id = 1", &[]),
            // Queries in parentheses, and CREATE TABLE AS.
            (
                &[Postgres],
                "(with d as (delete from t returning *) select * from d)",
                &["delete from t"],
            ),
            (
                &[Postgres],
                "explain analyze (with d as (delete from t returning *) select * from d)",
                &["delete from t"],
            ),
            (
                &[Postgres],
                "explain (analyze) ((with d as (delete from t) select 1))",
                &["delete from t"],
            ),
            (
                &[Postgres],
                "explain (verbose) (with d as (delete from t) select 1)",
                &[],
            ),
            (
                &[Postgres],
                "create temp table c as with d as (delete from t returning *) select * from d",
                &["delete from t"],
            ),
            (
                &[Postgres],
                "create table c as with d as (delete from t where a = 1 returning *) select 1",
                &[],
            ),
            (
                &[Postgres],
                "create function f() returns int begin atomic \
                 with d as (delete from t returning 1) select 1; end",
                &[],
            ),
            (
                &[Postgres],
                "prepare p as with d as (delete from t) select 1",
                &[],
            ),
            // What servers skip before a statement.
            (&[Sqlite], "\u{feff}delete from t", &["delete"]),
            (&[Postgres, Mysql], "\u{b}delete from t", &["delete"]),
            (&[Mysql], "/*+ hint */ delete from t", &["delete"]),
            (&[Mysql], "/*!99999 select */ delete from t", &["delete"]),
            (&[Mysql], "/*+ hint */ delete from t where a = 1", &[]),
            // Comments that MySQL and MariaDB may run.
            (&[Mysql], "/*!50000 delete from t */", &["delete"]),
            (&[Mysql], "/*M!100100 delete */ from t", &["delete"]),
            (
                &[Mysql],
                "delete from t /*!99999 where a = 1 */",
                &["delete"],
            ),
            (&[Mysql], "delete /*! quick */ from t where a = 1", &[]),
            (&[Mysql], "/*!50000 delete from t where a = 1 */", &[]),
            (
                &[Mysql],
                "/*!50000 delete from t */ /*!99999 where a = 1 */",
                &["delete"],
            ),
            (&all, "explain", &[]),
            // Other uses of the words.
            (&all, "select * from t for update", &[]),
            (
                &all,
                "create table t (a int references u on delete cascade on update cascade)",
                &[],
            ),
            (
                &[Sqlite],
                "create trigger x after delete on t begin delete from u; end",
                &[],
            ),
            (
                &[Postgres],
                "insert into t values (1) on conflict (a) do update set a = 1",
                &[],
            ),
            (
                &[Mysql],
                "insert into t values (1) on duplicate key update a = 1",
                &[],
            ),
            (
                &[Postgres],
                "merge into t using u on t.a = u.a when matched then delete",
                &[],
            ),
            (&[Postgres], "do $$ begin delete from t; end $$", &[]),
            (&all, "insert into t select 1", &[]),
            (&all, "truncate t", &[]),
            (&all, "", &[]),
            (&all, ") delete", &[]),
        ];
        for (dialects, sql, expected) in cases {
            for &dialect in *dialects {
                let found = unfiltered_writes(sql, dialect);
                assert_eq!(found.len(), expected.len(), "{dialect:?}: {sql}");
                for (at, starts) in found.iter().zip(*expected) {
                    assert!(sql[*at..].starts_with(starts), "{dialect:?}: {sql}");
                }
            }
        }
    }

    #[test]
    fn a_byte_order_mark_is_no_part_of_a_sqlite_statement() {
        let sql = "select 1;\n\u{feff}delete from t;\u{feff}";
        let statements = split(sql, Dialect::Sqlite);
        let texts: Vec<_> = statements.iter().map(|s| s.text(sql)).collect();
        assert_eq!(texts, ["select 1", "delete from t"]);
        // Inside a word it belongs to the name.
        assert_eq!(split("a\u{feff}b", Dialect::Sqlite)[0].range, 0..5);
    }

    #[test]
    fn splits_on_semicolons_and_trims() {
        assert_eq!(
            texts("  select 1;\n\nselect 2 ;select 3", Dialect::Postgres),
            ["select 1", "select 2", "select 3"]
        );
    }

    #[test]
    fn records_ranges_and_ends() {
        let sql = "select 1;  select 2";
        let statements = split(sql, Dialect::Sqlite);
        assert_eq!(
            statements,
            [
                Statement {
                    range: 0..8,
                    end: 9
                },
                Statement {
                    range: 11..19,
                    end: 19
                }
            ]
        );
    }

    #[test]
    fn drops_empty_and_comment_only_statements() {
        assert_eq!(
            texts(";; -- only a comment\n; /* block */ ;\n", Dialect::Postgres),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn keeps_comments_inside_and_leading_comments_out() {
        assert_eq!(
            texts(
                "-- header\nselect 1 -- trailing ; not a split\n;",
                Dialect::Sqlite
            ),
            ["select 1"]
        );
        assert_eq!(
            texts("select /* ; */ 1;", Dialect::Sqlite),
            ["select /* ; */ 1"]
        );
    }

    #[test]
    fn semicolons_in_strings_and_identifiers_do_not_split() {
        let sql = r#"select 'a;b', 'it''s;', "x;y" from t; select 2"#;
        assert_eq!(
            texts(sql, Dialect::Postgres),
            [r#"select 'a;b', 'it''s;', "x;y" from t"#, "select 2"]
        );
    }

    #[test]
    fn sqlite_brackets_and_backticks() {
        assert_eq!(
            texts("select [a;b], `c;d` from t; select 2", Dialect::Sqlite),
            ["select [a;b], `c;d` from t", "select 2"]
        );
        // In PostgreSQL brackets are array syntax, not quotes.
        assert_eq!(
            texts("select a[1]; select 2", Dialect::Postgres),
            ["select a[1]", "select 2"]
        );
    }

    #[test]
    fn postgres_escape_strings() {
        assert_eq!(
            texts(r"select E'a\';b'; select 2", Dialect::Postgres),
            [r"select E'a\';b'", "select 2"]
        );
        // SQLite has no escape strings: the backslash is literal.
        assert_eq!(
            texts(r"select 'a\'; select 2", Dialect::Sqlite),
            [r"select 'a\'", "select 2"]
        );
    }

    #[test]
    fn postgres_dollar_quoting() {
        let sql = "create function f() returns int as $$ select 1; $$ language sql;\n\
                   do $body$ begin perform 1; end $body$;\nselect $1, a$b from t";
        assert_eq!(
            texts(sql, Dialect::Postgres),
            [
                "create function f() returns int as $$ select 1; $$ language sql",
                "do $body$ begin perform 1; end $body$",
                "select $1, a$b from t"
            ]
        );
    }

    #[test]
    fn postgres_nested_block_comments() {
        assert_eq!(
            texts("select /* a /* b; */ c; */ 1; select 2", Dialect::Postgres),
            ["select /* a /* b; */ c; */ 1", "select 2"]
        );
    }

    #[test]
    fn postgres_begin_atomic_bodies() {
        let sql = "create procedure p() language sql begin atomic \
                   insert into t values (case when true then 1 end); select 1; end;\n\
                   begin; commit;";
        assert_eq!(
            texts(sql, Dialect::Postgres),
            [
                "create procedure p() language sql begin atomic \
                 insert into t values (case when true then 1 end); select 1; end",
                "begin",
                "commit"
            ]
        );
    }

    #[test]
    fn sqlite_trigger_bodies() {
        let sql = "create temp trigger tr after insert on t begin\n  \
                   update t set n = case when new.n > 0 then 1 else 0 end;\n  \
                   delete from u;\nend;\nbegin transaction; commit;";
        assert_eq!(
            texts(sql, Dialect::Sqlite),
            [
                "create temp trigger tr after insert on t begin\n  \
                 update t set n = case when new.n > 0 then 1 else 0 end;\n  \
                 delete from u;\nend",
                "begin transaction",
                "commit"
            ]
        );
    }

    #[test]
    fn mysql_quoting_and_comments() {
        let sql = "select `a;b`, 'it\\'s;', \"x\\\";y\" from t # hash; comment\n; \
                   select 1--1; select 2 -- dash; comment\n; select 3";
        assert_eq!(
            texts(sql, Dialect::Mysql),
            [
                "select `a;b`, 'it\\'s;', \"x\\\";y\" from t",
                "select 1--1",
                "select 2",
                "select 3"
            ]
        );
        // Versioned code and optimizer hints are statement text.
        assert_eq!(
            texts(
                "/*!40101 SET NAMES utf8 */; select /*+ NO_ICP(t) */ 1",
                Dialect::Mysql
            ),
            ["/*!40101 SET NAMES utf8 */", "select /*+ NO_ICP(t) */ 1"]
        );
        // `#` is no comment elsewhere.
        assert_eq!(
            texts("select a #> 'b'; select 2", Dialect::Postgres),
            ["select a #> 'b'", "select 2"]
        );
    }

    #[test]
    fn mysql_compound_bodies() {
        let sql = "CREATE DEFINER=`root`@`localhost` PROCEDURE p(n int)\nBEGIN\n  \
                   DECLARE i int DEFAULT 0;\n  \
                   lbl: WHILE i < n DO\n    \
                   IF i = 2 THEN SET i = i + 1; END IF;\n    \
                   CASE i WHEN 1 THEN SELECT 1; ELSE BEGIN SELECT 2; END; END CASE;\n    \
                   SET i = (CASE WHEN i > 0 THEN i + 1 ELSE 1 END);\n    \
                   REPEAT SET i = i + 1; UNTIL i > 5 END REPEAT;\n  \
                   END WHILE lbl;\nEND;\n\
                   begin; commit;\n\
                   create trigger tr before insert on t for each row set new.a = 1;\n\
                   create function f() returns int deterministic return 1;\n\
                   BEGIN NOT ATOMIC SELECT 1; SELECT 2; END;\n\
                   select case when 1 then 2 end as x";
        let texts = texts(sql, Dialect::Mysql);
        assert_eq!(texts.len(), 7, "{texts:#?}");
        assert!(texts[0].starts_with("CREATE DEFINER"), "{texts:#?}");
        assert!(texts[0].ends_with("END WHILE lbl;\nEND"), "{texts:#?}");
        assert_eq!(texts[1..3], ["begin", "commit"]);
        assert!(texts[3].starts_with("create trigger"));
        assert!(texts[4].starts_with("create function"));
        assert_eq!(texts[5], "BEGIN NOT ATOMIC SELECT 1; SELECT 2; END");
        assert_eq!(texts[6], "select case when 1 then 2 end as x");
    }

    #[test]
    fn mysql_read_only_and_modifying() {
        let my = |sql| read_only(sql, Dialect::Mysql);
        for sql in [
            "show tables",
            "describe t",
            "desc t",
            "select 1",
            "explain select 1",
        ] {
            assert!(my(sql), "{sql}");
        }
        for sql in [
            "select * from t into outfile '/x'",
            "explain analyze select 1",
        ] {
            assert!(!my(sql), "{sql}");
        }
        assert!(!read_only("describe t", Dialect::Postgres));
        assert!(modifies_data(
            "insert into t values (1) returning id",
            Dialect::Mysql
        ));
        assert!(modifies_data("replace into t values (1)", Dialect::Mysql));
    }

    #[test]
    fn unterminated_quotes_run_to_the_end() {
        assert_eq!(
            texts("select 'abc; select 2", Dialect::Postgres),
            ["select 'abc; select 2"]
        );
        // An unterminated comment is still a comment, not statement text.
        assert_eq!(
            texts("select /* open; select 2", Dialect::Sqlite),
            ["select"]
        );
        assert_eq!(
            texts("select $x$ a; b", Dialect::Postgres),
            ["select $x$ a; b"]
        );
        assert_eq!(texts("select [a; b", Dialect::Sqlite), ["select [a; b"]);
    }

    #[test]
    fn non_ascii_text() {
        assert_eq!(
            texts("select 'ä;ö', ünïcode from t; select 2", Dialect::Postgres),
            ["select 'ä;ö', ünïcode from t", "select 2"]
        );
    }

    #[test]
    fn statement_at_cursor() {
        let sql = "select 1;  select 2;\n\nselect 3\n  from t;\n";
        let statements = split(sql, Dialect::Postgres);
        let at = |offset| statement_at(sql, &statements, offset);
        assert_eq!(at(0), Some(0));
        assert_eq!(at(8), Some(0), "on the semicolon");
        assert_eq!(at(10), Some(0), "after the statement on the same line");
        assert_eq!(at(11), Some(1));
        assert_eq!(at(20), Some(1), "end of line after the second statement");
        assert_eq!(at(21), None, "empty line between statements");
        assert_eq!(at(sql.find("from").unwrap()), Some(2), "continuation line");
        assert_eq!(at(sql.len()), None, "empty last line");
        let indented = "   select 1;";
        let statements = split(indented, Dialect::Postgres);
        assert_eq!(
            statement_at(indented, &statements, 0),
            Some(0),
            "before it on the line"
        );
    }

    #[test]
    fn recognises_data_modifying_statements() {
        let pg = |sql| modifies_data(sql, Dialect::Postgres);
        assert!(pg("insert into t values (1) returning *"));
        assert!(pg("  -- note\n/* x */ Update t set x = 1 returning x"));
        assert!(pg("delete from t returning *"));
        assert!(pg("merge into t using s on true when matched then delete"));
        assert!(pg("with d as (delete from t returning *) select * from d"));
        assert!(pg(
            "with u as (update t set x = 1 returning *) select * from u"
        ));
        assert!(modifies_data("replace into t values (1)", Dialect::Sqlite));
        assert!(!pg("select 'insert' from t"));
        assert!(!pg("select * from t for update"));
        assert!(!pg("with a as (select 1) select * from a for update"));
        assert!(!pg(
            "with a as (select 1) select * from a for no key update"
        ));
        assert!(!pg("with a as (select $$delete$$) select * from a"));
        assert!(!pg("select 1"));
        assert!(!pg(""));
        assert!(!pg("-- only a comment"));
    }

    #[test]
    fn recognises_copy_with_the_client_stream() {
        fn word(sql: &str) -> Option<&str> {
            copy_stream(sql, Dialect::Postgres).map(|c| &sql[c.word])
        }
        fn from(sql: &str) -> Option<bool> {
            copy_stream(sql, Dialect::Postgres).map(|c| c.from)
        }
        // The keyword decides the direction; either stream word goes with either.
        assert_eq!(from("copy t from stdin"), Some(true));
        assert_eq!(from("copy t to stdout"), Some(false));
        assert_eq!(word("copy t to stdin"), Some("stdin"));
        assert_eq!(from("copy t to stdin"), Some(false));
        assert_eq!(word("copy t from stdout"), Some("stdout"));
        assert_eq!(from("copy t from stdout"), Some(true));
        assert_eq!(from("copy (select 1 from t) TO STDIN"), Some(false));
        assert_eq!(word("copy t from stdin"), Some("stdin"));
        assert_eq!(word("COPY t TO STDOUT"), Some("STDOUT"));
        assert_eq!(
            word("-- load\n Copy s.t (a, b) From StdIn With (format csv, header)"),
            Some("StdIn")
        );
        assert_eq!(
            word("copy (select a from t where b in (select 1)) to stdout with csv"),
            Some("stdout")
        );
        assert_eq!(word("copy binary t from stdin"), Some("stdin"));
        assert_eq!(word("copy t from /* x */ stdin"), Some("stdin"));
        for sql in [
            "copy t from '/tmp/t.csv'",
            "copy t to '/tmp/stdout'",
            "copy t to program 'gzip > /tmp/t.gz'",
            "copy (select 'from stdin') to '/tmp/x'",
            "copy (select stdin from t) to '/tmp/x'",
            "copy t (\"to\") from '/tmp/x'",
            "copy t from \"stdin\"",
            "select * from stdin",
            "-- copy t from stdin\nselect 1",
            "copy t to '/x'; copy t from stdin",
            "copy",
            "",
        ] {
            assert_eq!(word(sql), None, "{sql}");
        }
        assert_eq!(copy_stream("copy t from stdin", Dialect::Sqlite), None);
        assert_eq!(copy_stream("copy t from stdin", Dialect::Mysql), None);
    }

    #[test]
    fn recognises_read_only_statements() {
        let pg = |sql| read_only(sql, Dialect::Postgres);
        let lite = |sql| read_only(sql, Dialect::Sqlite);
        for sql in [
            "select * from t",
            "-- note\nSELECT 'insert into' from t for update",
            "with a as (select 1) select * from a",
            "values (1), (2)",
            "table t",
            "show search_path",
            "explain select 1",
            "(select 1) union (select 2)",
        ] {
            assert!(pg(sql), "{sql}");
        }
        for sql in [
            "update t set x = 1 returning *",
            "insert into t values (1) returning *",
            "delete from t returning *",
            "with d as (delete from t returning *) select * from d",
            "select * into copy from t",
            "explain analyze delete from t",
            "explain (analyze) select 1",
            "create table x as select 1",
            "select 1; delete from t",
            "call p()",
            "",
            "-- nothing",
            "'text'",
        ] {
            assert!(!pg(sql), "{sql}");
        }
        assert!(!lite("show tables"));
        for sql in [
            "pragma table_info(t)",
            "PRAGMA main.index_list('t')",
            "pragma user_version",
            "pragma journal_mode",
            "explain query plan select 1",
        ] {
            assert!(lite(sql), "{sql}");
        }
        for sql in [
            "pragma user_version = 3",
            "pragma foreign_keys(1)",
            "pragma optimize",
            "pragma wal_checkpoint",
            "pragma",
            "replace into t values (1)",
        ] {
            assert!(!lite(sql), "{sql}");
        }
    }

    #[test]
    fn plain_rollback_only_ends_the_transaction() {
        use Dialect::{Mysql, Postgres, Sqlite};
        for dialect in [Postgres, Mysql, Sqlite] {
            for sql in [
                "ROLLBACK",
                "rollback",
                "  Rollback ;",
                "rollback;;",
                "-- undo\nrollback /* all */ ;",
            ] {
                assert!(plain_rollback(sql, dialect), "{sql} ({dialect:?})");
            }
            for sql in [
                "",
                ";",
                "commit",
                "rollback to savepoint s",
                "rollback to s",
                "rollback; select 1",
                "select 1; rollback",
                "rollback; rollback",
                "rollback 'x'",
                "rollback work work",
                "release savepoint s",
                "begin",
            ] {
                assert!(!plain_rollback(sql, dialect), "{sql} ({dialect:?})");
            }
        }
        for sql in [
            "rollback work",
            "ROLLBACK TRANSACTION;",
            "abort",
            "Abort Work",
            "abort transaction;",
        ] {
            assert!(plain_rollback(sql, Postgres), "{sql}");
        }
        for sql in [
            "rollback prepared 'tx'",
            "rollback and chain",
            "rollback and no chain",
            "abort and chain",
        ] {
            assert!(!plain_rollback(sql, Postgres), "{sql}");
        }
        assert!(plain_rollback("ROLLBACK WORK", Mysql));
        assert!(!plain_rollback("rollback transaction", Mysql));
        assert!(!plain_rollback("abort", Mysql));
        assert!(!plain_rollback("rollback work release", Mysql));
        assert!(plain_rollback("rollback transaction", Sqlite));
        assert!(!plain_rollback("rollback work", Sqlite));
        assert!(!plain_rollback("abort", Sqlite));
        assert!(!plain_rollback(
            "rollback transaction to savepoint s",
            Sqlite
        ));
    }
}
