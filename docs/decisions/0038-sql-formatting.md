# 0038. SQL formatting: whitespace only, line breaks by syntax

- Status: Accepted
- Date: 2026-12-22

## Context

SQL files should be formattable from Neovim like any other language: through the
language server (`textDocument/formatting`, `rangeFormatting`), aware of each
dialect's quoting and comments (#27). A formatter that rewrites SQL can break it:
dialect quirks (PostgreSQL `$$` bodies, MySQL backslash escapes and `#` comments,
SQLite `[names]`), comments, and code it does not fully understand.

## Decision

- **Our own formatter** (`crates/lsp/src/format/`) on the analysis lexer, which
  gains a layout mode: comments are tokens, PostgreSQL dollar-quoted strings are
  one literal, block comments nest, and only ASCII whitespace separates tokens
  (like the databases, U+00A0 and other non-ASCII characters belong to names). Rejected: the `sqlformat` crate (barely
  dialect-aware, few options) and `sqruff` (heavy; a linter too).
- **Only whitespace changes.** Keyword case, identifiers, literals, comments and
  token order stay as written. Every result is checked: tokenized again, its
  tokens (comments included) must equal the original ones. A statement that fails
  the check keeps its layout; if the whole text fails, no edits are returned.
  Either way a warning is logged.
- **Line breaks by syntax, never by width.** Clauses (`SELECT`, `FROM`, `WHERE`,
  joins, `GROUP BY`, `ORDER BY`, `LIMIT`, set operations, `VALUES`, `SET`,
  `RETURNING`, `ON CONFLICT`, ...) start lines; lists with several items get one
  item per line, indented; top-level `AND` / `OR` in conditions start indented
  lines (not the `AND` of `BETWEEN`); `WITH` is a clause only at the start of a
  query (not `with time zone`, `with ordinality`, `with rollup`); subqueries and `CASE` get indented lines of
  their own. Other parentheses stay on their line. Long lines stay long.
- **Laid out:** statements starting with `SELECT`, `WITH`, `INSERT`, `REPLACE`,
  `UPDATE`, `DELETE`, `VALUES`. Others (DDL, routines) keep their inner layout;
  only the space around them is normalized. So do statements with unbalanced
  parentheses.
- **Between statements** (whole-document formatting): `;` follows its statement,
  each statement starts a line, at most one blank line is kept; comments stay on
  their own line or after code as written; line comments always end their line.
- **Indentation** comes from the request's `tabSize` / `insertSpaces` (Neovim:
  `shiftwidth`, `expandtab`). No `[format]` settings: one fixed style.
- **Edits are minimal:** one edit per changed run of whitespace, so marks, signs
  and the cursor stay with their text.
- **Ranges** format whole statements: those the range touches (an empty range:
  the statement at the position, as for running). A range touching no statement
  changes nothing.
- **Code actions** "Format statement" (cursor) and "Format selection" carry the
  range and run the client command `querymoon.format`, registered by the app's
  Neovim plugin: code action requests carry no indentation settings, so it sends
  `rangeFormatting` with the buffer's. They are offered in every SQL file (also
  without a connection) when a statement is touched.
- **Files outside a connection** are laid out as PostgreSQL, but the result must
  keep its tokens under the rules of every dialect (a MySQL `'a\'  b'` is one
  string there, not in PostgreSQL); a statement that is read differently keeps its
  layout. A file of a connection is checked with its dialect only (MySQL's
  `NO_BACKSLASH_ESCAPES` is not known, as for splitting statements).
- **`gq` keeps Neovim's default:** when the server attaches, Neovim sets
  `formatexpr` to `vim.lsp.formatexpr()` (unless the user set one), so
  `gq{motion}` formats SQL; `gw` still wraps text (e.g. comments) as before.

## Consequences

- Formatting can never change what a statement does.
- Users with their own SQL formatter (e.g. conform.nvim with pg_format) disable it
  under `vim.g.querymoon`, or keep it: `vim.lsp.buf.format()` uses querymoon's.
- Style options (e.g. leading commas) and layout of DDL and routine bodies are
  possible follow-ups.
