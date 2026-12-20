# 0032. Editing result cells: value-based edits, reviewed in Neovim

- Status: Accepted
- Date: 2026-12-19

## Context

Changing a few values of a query result meant writing an `UPDATE` by hand (#17).
The grid should allow editing cells, but what gets written must be visible
before it runs, a row changed by someone else since it was loaded must not be
overwritten silently, and the webview must not send SQL to run (ADR 0025).

## Decision

- **Which results are editable.** A statement that only reads (ADR 0025), whose
  columns all come from **one table**, with that table's **full primary key** in
  the result (SQLite: or its `rowid`). Where a column comes from is what the
  driver reports, not parsed from the SQL: PostgreSQL's `table_oid`/`column_id`
  from preparing the statement (looked up by name on the metadata connection),
  MySQL/MariaDB's `org_table`/`org_name`/schema, SQLite's column metadata
  (rusqlite feature `column_metadata`). The primary key comes from the table's
  columns. A view is its own origin, so it has no primary key and is not edited.
  An origin does not say which *reference* to a table a value came from, so a
  statement that reads its table more than once (a self-join, the table again
  in a subquery or through a CTE) or combines queries (`UNION`, `INTERSECT`,
  `EXCEPT`; SQLite reports the first part's origins for all rows) is
  read-only. This is checked on the statement's words (the tolerant analysis
  of the language server); when in doubt the result stays read-only.
  Anything else is read-only and the panel says why. Key columns, binary columns
  and values cut for the grid are not edited.
- **Only cell values in this step**, `NULL` included. Inserting and deleting
  rows, and editing results of several tables, are not part of it.
- **The webview sends values, not SQL.** Saving sends run id, statement index and
  per edited row its loaded values and the new ones. The backend checks them
  against the result and writes one `UPDATE` per row (identifiers quoted where
  needed; string literals that keep their text whatever the server settings,
  e.g. `E'…'` for backslashes on PostgreSQL, hex on MySQL; numbers unquoted in
  number columns).
- **Rows match by primary key and the loaded values of the edited columns**,
  compared as the grid shows them: PostgreSQL `col::text = '…'` (but `char(n)`
  with its own equality: as text it loses the padding the grid shows), MySQL
  `cast(col as char) = '…'` (so `json`, floats and time stamps compare as
  shown; literals with a backslash as `_utf8mb4 X'…'`, which is coercible like a
  quoted string, so its collation never clashes with the connection's), SQLite
  by value; `is null` for `NULL`. A SQLite column without declared type (or
  declared `ANY` in a `STRICT` table, from `pragma_table_list`) has no
  affinity, so a row's value keeps its own type (`5 = '5'` is false): a value
  shown like a number matches either (`v in (5, '5')`), and a new number is
  written with the row's type (`case typeof(v) when 'text' then '6' else 6
  end`; text when the loaded value is no number, the column's kind when it is
  `NULL`) (2026-12-20, #127). A binary key matches by its bytes (from the
  `\x…` the grid shows): `X'…'` on SQLite and MySQL/MariaDB, `E'\\x…'::bytea`
  on PostgreSQL; a cut or malformed one leaves the row unidentified (2026-12-19,
  #122). **Every statement must match
  exactly one row** (MySQL: rows *matched*, from the server's info, since
  affected rows leave out unchanged ones); otherwise nothing is saved and the
  row is marked.
- **Review in Neovim.** Save opens a read-only floating window in Neovim with
  the statements (`filetype=sql`, wrapping on in that window only; at least 60%
  of the editor's width and half its height, padded, so they are easy to read)
  and moves focus there. `<CR>` applies, `q` or `<Esc>` aborts (`[keymaps]` `apply_edits`,
  `abort_edits`; `:QuerymoonApplyEdits`, `:QuerymoonAbortEdits`); closing the
  window aborts. Applying and aborting are LSP commands (`querymoon.applyEdits`,
  `querymoon.abortEdits`, by the edits' id), so they go through the language
  server like every run. The statements applied are the ones shown; nothing in
  the window flows back. One preview at a time: a new one replaces the old.
  Rejected: an editable preview whose text runs (the matching would then only
  hold if the user kept it); a preview dialog in the webview (the review belongs
  where SQL is read).
- **Transactions** (ADR 0027): in the connection's shared session, one run per
  connection. With auto-commit on and no open transaction, all statements run
  in a transaction of their own, committed when all match. Otherwise they join
  the open transaction (opening one with auto-commit off) behind a savepoint;
  a failure rolls back to it, so the transaction stays usable (also on
  PostgreSQL, where a failed statement would fail it). Refused in a failed
  transaction and while a query runs. The session reconnects a lost execution
  connection quietly; the updates therefore run only on the connection the
  transaction began on (a generation counter), and commit or release checks
  it is still the same one with the transaction open, so a lost connection
  never leaves some rows saved while "nothing saved" is reported.
- **No preview left hanging:** Cancel in the panel also works while the
  changes are shown (it drops them and closes the window), and edits waiting
  for an answer are dropped when Neovim restarts, exits or crashes.
- **After saving** the statement runs again (in its current sort), so the grid
  shows what the database stored. Pending changes lock sorting; they are lost
  when the buffer runs again.

## Consequences

- Editing needs no extra query per run: origins come with the statement; the
  table lookup happens once per result, when the panel asks.
- Comparing as text can be looser than equality (case-insensitive collations,
  `PAD SPACE`; in an untyped SQLite column, a value changed between number and
  text that looks the same), never stricter for values the grid shows
  unchanged.
- An untyped SQLite primary key can hold both `2` and `'2'` as two rows;
  `k in (2, '2')` matches both, so such a row is not saved and is shown as a
  conflict (never written wrongly).
