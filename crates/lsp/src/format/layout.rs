//! Lays out one statement: decides where lines break and how deep they are
//! indented, then prints the whitespace between its tokens. Only whitespace is
//! decided here; the tokens themselves are never touched.

use crate::analysis::lexer::{Kind, Token};

/// Where a significant token goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Break {
    /// On the current line.
    Inline,
    /// At the start of a new line, indented to this level.
    Line(usize),
}

/// How a clause's body is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    /// Comma-separated items: one per line when there are several.
    List,
    /// A condition: top-level `AND` / `OR` start indented lines.
    Condition,
    /// Everything on the clause's line.
    Plain,
}

/// Statements laid out; anything else keeps its inner layout.
const IN_SCOPE: &[&str] = &[
    "SELECT", "WITH", "INSERT", "REPLACE", "UPDATE", "DELETE", "VALUES",
];

/// Words that open a query inside parentheses (a subquery).
const QUERY_START: &[&str] = &["SELECT", "WITH", "VALUES", "INSERT", "UPDATE", "DELETE"];

/// Words after `SELECT` that belong on its line.
const SELECT_MODIFIERS: &[&str] = &[
    "DISTINCT",
    "ALL",
    "DISTINCTROW",
    "HIGH_PRIORITY",
    "STRAIGHT_JOIN",
    "SQL_SMALL_RESULT",
    "SQL_BIG_RESULT",
    "SQL_BUFFER_RESULT",
    "SQL_NO_CACHE",
    "SQL_CACHE",
    "SQL_CALC_FOUND_ROWS",
];

/// Words that may come before `JOIN` in a join.
const JOIN_WORDS: &[&str] = &[
    "NATURAL", "LEFT", "RIGHT", "FULL", "INNER", "CROSS", "OUTER",
];

/// Lays out the significant tokens of a statement.
struct Layout<'a> {
    tokens: Vec<&'a Token>,
    /// For each `(`, the index of its `)`.
    close: Vec<Option<usize>>,
    breaks: Vec<Break>,
}

impl<'a> Layout<'a> {
    /// `None` when the parentheses do not balance.
    fn new(tokens: Vec<&'a Token>) -> Option<Self> {
        let mut close = vec![None; tokens.len()];
        let mut open = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            match token.kind {
                Kind::Open => open.push(i),
                Kind::Close => close[open.pop()?] = Some(i),
                _ => {}
            }
        }
        if !open.is_empty() {
            return None;
        }
        let breaks = vec![Break::Inline; tokens.len()];
        Some(Self {
            tokens,
            close,
            breaks,
        })
    }

    /// The token at `i` as an uppercase keyword, if it is a bare word.
    fn word(&self, i: usize) -> Option<String> {
        self.tokens
            .get(i)
            .filter(|t| t.kind == Kind::Word)
            .map(|t| t.text.to_ascii_uppercase())
    }

    fn is(&self, i: usize, keyword: &str) -> bool {
        self.tokens.get(i).is_some_and(|t| t.is(keyword))
    }

    /// The `END` of the `CASE` at `i`, before `hi`.
    fn case_end(&self, i: usize, hi: usize) -> Option<usize> {
        let mut depth = 0;
        let mut j = i + 1;
        while j < hi {
            if self.is(j, "CASE") {
                depth += 1;
            } else if self.is(j, "END") {
                if depth == 0 {
                    return Some(j);
                }
                depth -= 1;
            }
            j = self.close[j].map_or(j + 1, |c| c + 1);
        }
        None
    }

    /// The index after the group starting at `i` (parentheses, `CASE ... END`).
    fn skip(&self, i: usize, hi: usize) -> usize {
        if let Some(c) = self.close[i] {
            c + 1
        } else if self.is(i, "CASE")
            && let Some(end) = self.case_end(i, hi)
        {
            end + 1
        } else {
            i + 1
        }
    }

    /// Whether the parentheses opening at `i` hold a subquery.
    fn is_block(&self, i: usize) -> bool {
        self.word(i + 1)
            .is_some_and(|w| QUERY_START.contains(&w.as_str()))
    }

    /// A clause starting at `i` (in a query whose tokens start at `lo`): the end of
    /// its head and how its body is laid out.
    fn clause_at(&self, i: usize, lo: usize) -> Option<(usize, Body)> {
        let word = self.word(i)?;
        let previous = if i > lo { self.word(i - 1) } else { None };
        let previous = previous.as_deref();
        let next = |k: usize| self.word(i + k);
        let next_is = |k: usize, keyword: &str| self.is(i + k, keyword);
        match word.as_str() {
            "SELECT" => {
                let mut head = i + 1;
                while let Some(w) = self.word(head)
                    && SELECT_MODIFIERS.contains(&w.as_str())
                {
                    head += 1;
                    if w == "DISTINCT"
                        && self.is(head, "ON")
                        && let Some(c) = self.tokens.get(head + 1).and(self.close[head + 1])
                    {
                        head = c + 1;
                    }
                }
                Some((head, Body::List))
            }
            "FROM" if previous != Some("DISTINCT") => Some((i + 1, Body::List)),
            "WHERE" | "HAVING" | "JOIN" | "STRAIGHT_JOIN" => Some((i + 1, Body::Condition)),
            "GROUP" | "ORDER" if next_is(1, "BY") => Some((i + 2, Body::List)),
            "WINDOW" | "RETURNING" => Some((i + 1, Body::List)),
            "SET" if previous != Some("CHARACTER") => Some((i + 1, Body::List)),
            "VALUES" if previous != Some("DEFAULT") => Some((i + 1, Body::List)),
            "LIMIT" | "OFFSET" | "FETCH" | "INTO" => Some((i + 1, Body::Plain)),
            "FOR"
                if next(1)
                    .is_some_and(|w| matches!(w.as_str(), "UPDATE" | "SHARE" | "NO" | "KEY")) =>
            {
                Some((i + 1, Body::Plain))
            }
            "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" => {
                let quantified = next_is(1, "ALL") || next_is(1, "DISTINCT");
                Some((i + 1 + usize::from(quantified), Body::Plain))
            }
            // Only at the start of a query: not `timestamp with time zone`,
            // `with ordinality`, `with rollup`, `with ties`.
            "WITH" if i == lo => Some((i + 1 + usize::from(next_is(1, "RECURSIVE")), Body::List)),
            "INSERT" | "REPLACE" => {
                // INSERT [OR ...|IGNORE|...] INTO; REPLACE only with INTO (not the function).
                let into =
                    (1..=4).find(|&k| next_is(k, "INTO") && (1..k).all(|m| next(m).is_some()));
                match into {
                    Some(k) => Some((i + k + 1, Body::Plain)),
                    None if word == "INSERT" => Some((i + 1, Body::Plain)),
                    None => None,
                }
            }
            "UPDATE" if !matches!(previous, Some("DO" | "FOR" | "KEY")) => {
                Some((i + 1, Body::Plain))
            }
            "DELETE" if previous != Some("ON") => {
                Some((i + 1 + usize::from(next_is(1, "FROM")), Body::Plain))
            }
            "ON" if next_is(1, "CONFLICT") => Some((i + 2, Body::Plain)),
            "ON" if next_is(1, "DUPLICATE") && next_is(2, "KEY") && next_is(3, "UPDATE") => {
                Some((i + 4, Body::List))
            }
            w if JOIN_WORDS.contains(&w) => {
                let mut k = i + 1;
                while self
                    .word(k)
                    .is_some_and(|w| JOIN_WORDS.contains(&w.as_str()))
                    && k < i + 4
                {
                    k += 1;
                }
                self.is(k, "JOIN").then_some((k + 1, Body::Condition))
            }
            _ => None,
        }
    }

    /// Lays out a query: each clause on its own line at `level`.
    fn query(&mut self, lo: usize, hi: usize, level: usize) {
        let mut clauses = Vec::new();
        let mut i = lo;
        while i < hi {
            if let Some((head, body)) = self.clause_at(i, lo) {
                clauses.push((i, head.min(hi), body));
                i = head;
            } else {
                i = self.skip(i, hi);
            }
        }
        let first = clauses.first().map_or(hi, |c| c.0);
        if first > lo {
            self.expr(lo, first, level, false);
        }
        for (n, &(start, head, body)) in clauses.iter().enumerate() {
            let end = clauses.get(n + 1).map_or(hi, |c| c.0);
            self.breaks[start] = Break::Line(level);
            self.inline(start + 1, head, level);
            match body {
                Body::List => self.list(head, end, level),
                Body::Condition => self.expr(head, end, level, true),
                Body::Plain => self.expr(head, end, level, false),
            }
        }
    }

    /// Comma-separated items: one per line, indented, when there are several.
    fn list(&mut self, lo: usize, hi: usize, level: usize) {
        let mut items = Vec::new();
        let mut start = lo;
        let mut i = lo;
        while i < hi {
            if self.tokens[i].kind == Kind::Comma {
                items.push((start, i));
                start = i + 1;
            }
            i = self.skip(i, hi);
        }
        items.push((start, hi));
        if items.len() < 2 {
            self.expr(lo, hi, level, false);
            return;
        }
        for (start, end) in items {
            if start < end {
                self.breaks[start] = Break::Line(level + 1);
                self.expr(start, end, level + 1, false);
            }
        }
    }

    /// An expression on a line at `level`: subqueries and `CASE` get lines of
    /// their own; in a condition, top-level `AND` / `OR` start indented lines.
    fn expr(&mut self, lo: usize, hi: usize, level: usize, condition: bool) {
        let mut line = level;
        let mut between = false;
        let mut i = lo;
        while i < hi {
            if let Some(c) = self.close[i] {
                self.parens(i, c, line);
                i = c + 1;
                continue;
            }
            if self.is(i, "CASE")
                && let Some(end) = self.case_end(i, hi)
            {
                self.case(i, end, line);
                i = end + 1;
                continue;
            }
            if condition {
                if self.is(i, "BETWEEN") {
                    between = true;
                } else if self.is(i, "AND") && between {
                    between = false;
                } else if (self.is(i, "AND") || self.is(i, "OR")) && i > lo {
                    line = level + 1;
                    self.breaks[i] = Break::Line(line);
                }
            }
            i += 1;
        }
    }

    /// Parentheses on a line at `level`: a subquery is indented on lines of its
    /// own, anything else stays on the line.
    fn parens(&mut self, open: usize, close: usize, level: usize) {
        if self.is_block(open) {
            self.query(open + 1, close, level + 1);
            self.breaks[close] = Break::Line(level);
        } else {
            self.inline(open + 1, close, level);
        }
    }

    /// Tokens that stay on a line at `level`, except subqueries among them.
    fn inline(&mut self, lo: usize, hi: usize, level: usize) {
        let mut i = lo;
        while i < hi {
            if let Some(c) = self.close[i] {
                self.parens(i, c, level);
                i = c + 1;
            } else {
                i += 1;
            }
        }
    }

    /// `CASE` on a line at `level`: each `WHEN` / `ELSE` on an indented line,
    /// `END` back at `level`.
    fn case(&mut self, start: usize, end: usize, level: usize) {
        let mut i = start + 1;
        while i < end {
            if let Some(c) = self.close[i] {
                self.parens(i, c, level + 1);
                i = c + 1;
            } else if self.is(i, "CASE")
                && let Some(e) = self.case_end(i, end)
            {
                self.case(i, e, level + 1);
                i = e + 1;
            } else {
                if self.is(i, "WHEN") || self.is(i, "ELSE") {
                    self.breaks[i] = Break::Line(level + 1);
                }
                i += 1;
            }
        }
        self.breaks[end] = Break::Line(level);
    }
}

fn is_comment(token: &Token) -> bool {
    matches!(token.kind, Kind::LineComment | Kind::BlockComment)
}

/// A string literal (PostgreSQL concatenates adjacent ones only across a line break).
fn is_string(token: &Token) -> bool {
    token.kind == Kind::Literal
        && (token.text.starts_with('\'')
            || token.text.len() > 1 && token.text[1..].starts_with('\'')
            || token.text.starts_with('"'))
}

/// The space between two tokens on one line; `original` is what was there.
fn spacing(previous: &Token, token: &Token, original: &str) -> &'static str {
    if matches!(token.kind, Kind::Comma | Kind::Semicolon | Kind::Close)
        || previous.kind == Kind::Open
    {
        ""
    } else if previous.kind == Kind::Comma || is_comment(token) || !original.is_empty() {
        " "
    } else {
        ""
    }
}

/// The whitespace before each token of a statement (`tokens`, comments included,
/// from `source`), laid out with `indent` per level after `base` (the statement's
/// own indentation). The first entry is always empty. `None` when the statement
/// keeps its layout (not a kind that is laid out, or unbalanced parentheses).
#[must_use]
pub fn statement(tokens: &[Token], source: &str, indent: &str, base: &str) -> Option<Vec<String>> {
    let significant: Vec<usize> = (0..tokens.len())
        .filter(|&i| !is_comment(&tokens[i]))
        .collect();
    let first = tokens.get(*significant.first()?)?;
    if !(first.kind == Kind::Word && IN_SCOPE.iter().any(|k| first.is(k))) {
        return None;
    }
    let mut layout = Layout::new(significant.iter().map(|&i| &tokens[i]).collect())?;
    let count = layout.tokens.len();
    layout.query(0, count, 0);

    let mut breaks = vec![None; tokens.len()];
    for (n, &i) in significant.iter().enumerate() {
        breaks[i] = Some(layout.breaks[n]);
    }
    let line = |level: usize| format!("\n{base}{}", indent.repeat(level));
    let mut seps = vec![String::new()];
    let mut level = 0;
    // The last token needs the next one on a new line (a line comment, or a
    // comment on its own line followed by a line break).
    let mut pending = false;
    // The last token is a comment that started a line of its own.
    let mut took_line = false;
    for i in 1..tokens.len() {
        let (previous, token) = (&tokens[i - 1], &tokens[i]);
        let original = &source[previous.range.end..token.range.start];
        let sep = if is_comment(token) {
            let own_line = original.contains('\n');
            let after = tokens
                .get(i + 1)
                .map_or("", |next| &source[token.range.end..next.range.start]);
            let sep = if own_line || pending {
                // At the level of the line it introduces.
                let next_line = breaks[i..].iter().flatten().next().and_then(|b| match b {
                    Break::Line(l) => Some(*l),
                    Break::Inline => None,
                });
                line(next_line.unwrap_or(level + 1))
            } else {
                " ".to_owned()
            };
            pending = token.kind == Kind::LineComment || (own_line && after.contains('\n'));
            took_line = sep.starts_with('\n');
            seps.push(sep);
            continue;
        } else {
            match breaks[i].unwrap_or(Break::Inline) {
                Break::Line(l) => {
                    level = l;
                    if pending || !took_line {
                        line(l)
                    } else {
                        // A comment on its own line took this line already.
                        " ".to_owned()
                    }
                }
                Break::Inline if pending => line(level + 1),
                Break::Inline
                    if is_string(previous) && is_string(token) && original.contains('\n') =>
                {
                    line(level + 1)
                }
                Break::Inline => spacing(previous, token, original).to_owned(),
            }
        };
        pending = false;
        took_line = false;
        seps.push(sep);
    }
    Some(seps)
}
