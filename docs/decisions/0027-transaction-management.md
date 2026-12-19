# 0027. Transaction management: auto-commit per session, state from the database

- Status: Accepted
- Date: 2026-12-18

## Context

Until now every statement committed on its own (ADR 0012); explicit transactions
worked only by typing `BEGIN`/`COMMIT`, and nothing showed that one was open.
Closing a session (disconnect, saving or deleting the connection, quitting) rolled
an open transaction back without a word (#16).

## Decision

- **Per connection.** A connection's buffers share one execution session (ADR
  0009), so they share one transaction.
- **Connection header** above the editor (as in JetBrains IDEs): the current
  buffer's connection with an **Auto-commit** toggle, a "Transaction open" /
  "Transaction failed" indicator, and **Commit** / **Rollback**. Buffers without a
  connection show none. The header is fed by a per-connection `SessionState`
  (`session-state` event, `session_state` command), so later state (the active
  database, #11) is a field added there.
- **Auto-commit** is on by default, per session, and not saved: a new session
  starts with it on. **Off:** a run that finds no transaction opens one first
  (`BEGIN`); it stays open until Commit or Rollback, from the header, Neovim or
  SQL. Switching auto-commit on leaves an open transaction open (Commit or
  Rollback ends it). Statements of one run after a `COMMIT` in that run's SQL
  autocommit (the check happens when a run starts).
- **The state comes from the database**, read after every run, every fetch that
  ends a result, and every commit/rollback; not from parsing `BEGIN`/`COMMIT`.
  - SQLite: `is_autocommit()` on the execution connection.
  - PostgreSQL: `tokio-postgres` does not expose the protocol's transaction
    status (`ReadyForQuery`). Rejected: a lower-level protocol client (too much
    to own), `pg_stat_activity` (the probe itself is the active query),
    `SAVEPOINT` probing (logs an error on the server for every run outside a
    transaction), tracking `BEGIN`/`COMMIT` in the SQL (misses functions,
    errors, `COMMIT AND CHAIN`, ...). Chosen: the probe
    `select transaction_timestamp() <> statement_timestamp()` over the simple
    query protocol. PostgreSQL documents that both are equal during the first
    command of a transaction; inside an explicit block the probe is a later
    command. A failed (aborted) block refuses the probe with `25P02`, which
    gives the **failed** state. While a result is open the connection is busy,
    so the state is probed before a statement that may leave its result open
    (one that returns rows and does not modify data) and kept until the result
    ends.
- **Open results inside a transaction keep it alive.** Closing a result early
  (scrolling stopped, another statement, commit) cancels its query, which fails
  a PostgreSQL transaction. Such a result is therefore guarded by a savepoint;
  after the cancel the app rolls back to it, so only the cancelled read is
  undone. A statement that fails on its own still fails the transaction, as in
  `psql`.
- **Commit** of a failed transaction is refused (PostgreSQL would silently roll
  it back); Rollback is offered. Commit and Rollback are refused while a query
  runs on the connection (cancel it first).
- 2026-12-19 (#103): **A transaction lost with its connection is a state of
  its own, `lost`, never passed off as committed.** The server rolls it back
  when the execution connection is lost; a lost connection used to read as "no
  transaction", so Commit reported success and a manual-mode run quietly began
  a new one. The driver remembers whether a transaction was open on the
  execution connection (last probe, `begin`/`commit`/`rollback`). Whatever
  finds that connection lost (state probe, statement, page fetch, cell-edit
  `UPDATE`, commit; after a failed command an empty query tells a lost
  PostgreSQL connection apart without depending on timing) turns the state
  into `lost`, which stays until rolled back, like a failed transaction: the
  header shows "Transaction lost", Commit is refused with "The connection to
  the server was lost; the server rolled back the open transaction. Roll it
  back to continue." (`LOST_TRANSACTION`), runs and edits are refused with the
  same message, and Rollback only clears it (the next run reconnects).
  2026-12-19: a run of a single plain `ROLLBACK` (`ROLLBACK [WORK |
  TRANSACTION]`, PostgreSQL also `ABORT`; case, comments and a trailing `;`
  do not matter) clears it the same way and is reported as a statement that
  ran; nothing is sent to the dead connection. `ROLLBACK TO SAVEPOINT`, other
  forms (`AND CHAIN`, `PREPARED`) and runs with more statements stay refused.
  Rejected: reporting the loss once and going on, since every path that
  happens to notice it first (e.g. the state refresh after a run) would have
  to tell the user. PostgreSQL and MySQL/MariaDB alike; SQLite cannot lose its
  connection.
  2026-12-19: what is open is kept current within a run too, so `begin; …`
  lost mid-run is `lost`, and `commit; …` lost later is not. MySQL/MariaDB:
  the state from the status flags of every statement's OK packet (no extra
  round trip). PostgreSQL: the state probe after a successful transaction
  control statement (`BEGIN`, `START`, `COMMIT`, `END`, `ROLLBACK`, `ABORT`,
  `PREPARE`); no other statement opens or ends a block, so others cost
  nothing extra. A connection lost while a commit was on its way (Commit, or
  a typed `COMMIT`/`END`) is not `lost`: the server may have committed. The
  transaction is over and the commit fails with "The connection to the server
  was lost during the commit; whether the transaction was committed is
  unknown. Check the data." (`COMMIT_OUTCOME_UNKNOWN`).
- **Neovim:** LSP commands `querymoon.commit`, `querymoon.rollback`,
  `querymoon.toggleAutoCommit`; user commands `:QuerymoonCommit`,
  `:QuerymoonRollback`, `:QuerymoonAutoCommit`; `<Plug>` mappings and keys in
  `[keymaps]` (`commit = "<C-F3>"`, `rollback = "<C-F4>"`, `toggle_auto_commit`
  unset by default). The outcome is a short LSP message (long ones would make
  Neovim wait for Enter in narrow windows).
- **Ask before a session ends with an open transaction:** disconnect, saving or
  deleting the connection, and quitting ask to commit, roll back or cancel.
  The frontend asks (a `TransactionGuard` from React context: "may this go
  ahead for these connections?"), reading the state from the backend first;
  #11 (switching the database reconnects the session) uses the same guard.
  On quit the backend holds the close request back (`CloseGuard` step `Ask`,
  before the save-on-close of ADR 0024), sends `quit-open-transactions` with
  the open sessions, and the frontend quits again (`app_quit`) once they are
  ended; Cancel keeps the app open.

## Consequences

- One extra round trip per run on PostgreSQL (the probe), plus one before each
  row-returning statement, and two around a guarded result inside a
  transaction.
- A session dropped because its `connection.toml` changed on disk is not asked
  about (its transaction is rolled back by closing).
- If the webview does not answer the quit question the app stays open.
- Export re-runs a statement on its own session (ADR 0009), so it does not see
  changes of an open transaction; sorting re-runs on the shared session and does.
- A tree badge for open transactions is not part of this (#16 scope).
