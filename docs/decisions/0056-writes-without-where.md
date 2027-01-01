# 0056. Ask in Neovim before running UPDATE or DELETE without WHERE

- Status: Accepted
- Date: 2027-01-01

## Context

An `UPDATE` or `DELETE` without `WHERE` changes every row of a table. It is
usually a slip: the clause was forgotten, left out of the selection or cut off by
a stray `;`. With auto-commit on (the default, ADR 0027) it cannot be undone (#296).

## Decision

- **Per connection:** `unfiltered_writes` in `connection.toml` is `"ask"` (the
  default), `"allow"` or `"refuse"`, also in the connection dialog.
- **The language server checks the planned statements** before a run starts, so
  statement, selection and file runs are all covered. It asks once per run, before
  its first statement: cancelling never leaves a script half run. It asks with
  auto-commit off too, since the locks and the surprise are the same.
- **Found by words** (`split::unfiltered_writes`), like `read_only`: the
  `UPDATE` or `DELETE` has no `WHERE` at its own parenthesis level. Data-modifying
  CTEs, `COPY (DELETE …)`, MariaDB's `SET STATEMENT … FOR DELETE …` and
  `EXPLAIN ANALYZE` of a write (it executes) count.
  A `WHERE` inside a MySQL version comment (`/*!50000 … */`) only counts for a
  write in the same comment, since the server may skip it. Any other `WHERE` is
  enough, so `WHERE true` states the intent in the SQL. `LIMIT` or
  a join condition alone still asks. Not seen: writes inside functions,
  procedures, anonymous blocks, prepared statements and dynamic SQL, and mixes of
  version comments of which the server runs only some. This guards against accidents and
  is no security boundary. Rejected: `TRUNCATE` and `DROP`, which are explicit.
- **The prompt is a floating window in Neovim**, where the SQL is (as in ADR 0032).
  The server sends the request `querymoon/confirmRun` (connection, statements,
  lines); the plugin answers `{ run, remember }`. Rust decides, Lua only asks. An
  error, a closed window, a newer prompt or no answer never runs anything.
  Rejected: `vim.fn.confirm()` (no checkbox, blocks Neovim),
  `window/showMessageRequest` (buttons only, and its look depends on
  `vim.ui.select`), a dialog in the webview (takes focus out of the editor).
- **`y` runs, not `<CR>`:** statements run with `<C-CR>`, so pressing Enter again
  must not confirm a prompt nobody read.
- **"Remember for this session"** stops asking on that connection until its
  session ends, like auto-commit (ADR 0027), and is never saved. It ends with a
  disconnect, another database or any change of the connection's config.
- **What was shown is what runs:** the statements planned before asking run, and
  only if the connection still points at the same target (config, active database,
  session not ended since). Otherwise the run is rejected.

## Consequences

- Scripts that change whole tables on purpose ask once per run until they say
  `WHERE true`, the user remembers the answer, or the connection allows them.
- Changing the setting closes the connection's session, as any config change does.
