//! SQL formatting: changes whitespace only, never a token. Statements that are
//! laid out (`SELECT`, `WITH`, `INSERT`, `UPDATE`, `DELETE`, `VALUES`) get line
//! breaks by syntax; others keep their inner layout. Every result is checked: the
//! tokens (comments included) must be exactly the ones before, or nothing changes.

mod layout;

use crate::analysis::lexer::{Kind, Token, tokenize_layout};
use querymoon_db::split::{Dialect, Statement, split, statement_at};
use std::ops::Range;

/// A replacement of the whitespace in `range` (byte offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

/// One level of indentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indent(String);

impl Indent {
    /// From the editor's formatting options (`tabSize`, `insertSpaces`).
    #[must_use]
    pub fn new(tab_size: u32, insert_spaces: bool) -> Self {
        if insert_spaces {
            Self(" ".repeat(tab_size.max(1) as usize))
        } else {
            Self("\t".to_owned())
        }
    }
}

/// What to format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Everything, including the space between statements.
    Document,
    /// The statements touching this byte range.
    Range(Range<usize>),
    /// The statement at this byte offset (see [`statement_at`]).
    Statement(usize),
}

/// A statement and its tokens.
struct Located {
    /// Index of its first and last token.
    first: usize,
    last: usize,
    /// The token of its `;`, if one directly follows.
    semicolon: Option<usize>,
    /// Its position in the source (with `;`).
    span: Range<usize>,
}

/// Finds each statement's tokens; `None` for one whose bounds do not fall on tokens.
fn locate(tokens: &[Token], statements: &[Statement]) -> Vec<Option<Located>> {
    statements
        .iter()
        .map(|s| {
            let first = tokens.partition_point(|t| t.range.start < s.range.start);
            let last = tokens
                .partition_point(|t| t.range.start < s.range.end)
                .checked_sub(1)?;
            let bounded = tokens.get(first)?.range.start == s.range.start
                && tokens.get(last)?.range.end == s.range.end
                && first <= last;
            if !bounded {
                return None;
            }
            let semicolon = tokens
                .get(last + 1)
                .filter(|t| t.kind == Kind::Semicolon && t.range.end == s.end)
                .map(|_| last + 1);
            Some(Located {
                first,
                last,
                semicolon,
                span: s.range.start..s.end,
            })
        })
        .collect()
}

/// The indentation of the line `offset` is on, if only whitespace precedes it there.
fn line_indent(text: &str, offset: usize) -> &str {
    let start = text[..offset].rfind('\n').map_or(0, |n| n + 1);
    let before = &text[start..offset];
    if before.chars().all(|c| c == ' ' || c == '\t') {
        before
    } else {
        ""
    }
}

fn is_comment(token: &Token) -> bool {
    matches!(token.kind, Kind::LineComment | Kind::BlockComment)
}

/// One or two line breaks: a blank line stays (at most one).
fn breaks(original: &str) -> String {
    if original.matches('\n').count() >= 2 {
        "\n\n".to_owned()
    } else {
        "\n".to_owned()
    }
}

/// The tokens as `(kind, source text)`, to compare before and after.
fn fingerprint<'a>(tokens: &[Token], source: &'a str) -> Vec<(Kind, &'a str)> {
    tokens
        .iter()
        .map(|t| (t.kind, &source[t.range.clone()]))
        .collect()
}

/// Whether `formatted` has exactly the tokens of `source` (comments included),
/// read with the rules of each of `readings`.
fn unchanged(source: &str, formatted: &str, readings: &[Dialect]) -> bool {
    readings.iter().all(|&d| {
        fingerprint(&tokenize_layout(formatted, d), formatted)
            == fingerprint(&tokenize_layout(source, d), source)
    })
}

/// Every dialect: a text whose dialect is unknown must keep its tokens under
/// each one's rules (strings with backslashes, `"`, backticks, `#` differ).
const ALL_DIALECTS: &[Dialect] = &[Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite];

/// `tokens` joined with `seps` (the whitespace before each token).
fn join(tokens: &[Token], source: &str, seps: &[String]) -> String {
    let mut out = String::new();
    for (token, sep) in tokens.iter().zip(seps) {
        out.push_str(sep);
        out.push_str(&source[token.range.clone()]);
    }
    out
}

/// Which of `statements` (in `text`) `scope` formats.
fn selected(text: &str, statements: &[Statement], scope: &Scope) -> Vec<bool> {
    let at = |offset: usize| {
        let at = statement_at(text, statements, offset);
        (0..statements.len()).map(|i| Some(i) == at).collect()
    };
    match scope {
        Scope::Document => vec![true; statements.len()],
        Scope::Range(range) if range.is_empty() => at(range.start),
        Scope::Range(range) => statements
            .iter()
            .map(|s| s.range.start < range.end && range.start < s.end)
            .collect(),
        Scope::Statement(offset) => at(*offset),
    }
}

/// Whether formatting `scope` of `text` would touch any statement.
#[must_use]
pub fn has_statement(text: &str, dialect: Dialect, scope: &Scope) -> bool {
    selected(text, &split(text, dialect), scope).contains(&true)
}

/// The whitespace edits that format `scope` of `text`, written in `dialect`
/// (`None`: unknown, laid out as PostgreSQL but checked against every dialect).
/// Empty when nothing changes; `None` when the result would change more than
/// whitespace (then nothing is changed, and a warning is logged).
#[must_use]
pub fn format(
    text: &str,
    dialect: Option<Dialect>,
    indent: &Indent,
    scope: &Scope,
) -> Option<Vec<Edit>> {
    let readings = dialect.as_ref().map_or(ALL_DIALECTS, std::slice::from_ref);
    let dialect = dialect.unwrap_or(Dialect::Postgres);
    let tokens = tokenize_layout(text, dialect);
    if tokens.is_empty() {
        return Some(Vec::new());
    }
    let statements = split(text, dialect);
    let located = locate(&tokens, &statements);
    let selected = selected(text, &statements, scope);
    // The new whitespace before each token (and at the end); `None` keeps it.
    let mut seps: Vec<Option<String>> = vec![None; tokens.len() + 1];
    // Gaps inside statements, decided by the statements themselves.
    let mut inside = vec![false; tokens.len() + 1];
    let mut starts = vec![false; tokens.len()];
    for (statement, selected) in located.iter().zip(&selected) {
        let Some(s) = statement else { continue };
        starts[s.first] = true;
        inside[s.first + 1..=s.last].fill(true);
        if !selected {
            continue;
        }
        let base = match scope {
            Scope::Document => "",
            _ => line_indent(text, tokens[s.first].range.start),
        };
        let own = &tokens[s.first..=s.last];
        if let Some(laid_out) = layout::statement(own, text, &indent.0, base) {
            let formatted = join(own, text, &laid_out);
            let original = &text[s.span.start..tokens[s.last].range.end];
            if unchanged(original, &formatted, readings) {
                for (k, sep) in laid_out.into_iter().enumerate().skip(1) {
                    seps[s.first + k] = Some(sep);
                }
            } else {
                tracing::warn!(
                    statement = ?s.span,
                    "formatting would change more than whitespace; statement left as it is"
                );
            }
        }
        if let Some(semicolon) = s.semicolon {
            seps[semicolon] = Some(String::new());
            inside[semicolon] = true;
        }
    }

    if *scope == Scope::Document {
        seps[0] = Some(String::new());
        let tail = &text[tokens[tokens.len() - 1].range.end..];
        seps[tokens.len()] = Some(if tail.contains('\n') { "\n" } else { "" }.to_owned());
        for k in 1..tokens.len() {
            if inside[k] {
                continue;
            }
            let (previous, token) = (&tokens[k - 1], &tokens[k]);
            let original = &text[previous.range.end..token.range.start];
            seps[k] = if previous.kind == Kind::LineComment {
                Some(breaks(original))
            } else if token.kind == Kind::Semicolon {
                Some(String::new())
            } else if is_comment(token) || starts[k] {
                Some(if original.contains('\n') {
                    breaks(original)
                } else if starts[k] && previous.kind == Kind::Semicolon {
                    "\n".to_owned()
                } else {
                    " ".to_owned()
                })
            } else {
                None
            };
        }
    }

    let gap = |k: usize| {
        let start = if k == 0 { 0 } else { tokens[k - 1].range.end };
        let end = tokens.get(k).map_or(text.len(), |t| t.range.start);
        start..end
    };
    let all: Vec<String> = (0..=tokens.len())
        .map(|k| seps[k].clone().unwrap_or_else(|| text[gap(k)].to_owned()))
        .collect();
    let mut formatted = join(&tokens, text, &all);
    formatted.push_str(&all[tokens.len()]);
    if !unchanged(text, &formatted, readings) {
        tracing::warn!("formatting would change more than whitespace; nothing changed");
        return None;
    }
    Some(
        (0..=tokens.len())
            .filter_map(|k| {
                let range = gap(k);
                let new = seps[k].take()?;
                (text[range.clone()] != new).then_some(Edit { range, text: new })
            })
            .collect(),
    )
}

/// `text` with `edits` applied (ordered, not overlapping).
#[must_use]
pub fn apply(text: &str, edits: &[Edit]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for edit in edits {
        out.push_str(&text[at..edit.range.start]);
        out.push_str(&edit.text);
        at = edit.range.end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests;
