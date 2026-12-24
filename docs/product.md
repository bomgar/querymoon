# Product

querymoon is a desktop database client in the spirit of DBeaver or DataGrip,
for people who live in Neovim. The editor is a real, embedded Neovim with the
user's own configuration; SQL intelligence comes from a language server built
into the app. It runs on Linux and macOS and talks to PostgreSQL, MySQL / MariaDB and SQLite.

## Principles

- **Neovim is the editor, not a widget imitation.** The app embeds a real
  `nvim --embed` process and draws its UI. The user's config, plugins and keymaps
  load as usual; Neovim owns files, buffers, windows and tabs.
- **Everything SQL-related flows through LSP.** Running a query is an LSP command
  or code action, errors are LSP diagnostics, completion and hover are LSP
  features. The UI does not bypass the language server for editor interactions,
  so the user's completion plugin, diagnostic setup and keymaps just work.
- **Real UI where the editor is weak.** The connection tree and the result tables
  are native app UI. Both virtualize rows to keep large lists responsive.
  Their context menus support keyboard navigation and typeahead, and scroll
  when the actions exceed the window height.
- **One look.** The app's theme comes from the active Neovim colorscheme; single
  colors can be overridden.
- **Plain files.** Connections and their SQL files live in one working directory
  as TOML and `.sql` files, so they can be edited by hand and put under version
  control. Secrets never go into those files.
- **The database is the authority.** Syntax and semantic checks are done by the
  database itself (prepare, not execute), not by a parser of our own that could
  disagree with it.

## Features

### Editor
- Embedded system Neovim (0.13+) with the user's config; `vim.g.querymoon = true`
  is set before the config runs, so it can adapt (like `vim.g.vscode`). A prompt
  the config raises at startup ("-- More --", "Press ENTER") is shown in the
  editor and answered there.
- Fonts from `guifont` (else the bundled JetBrains Mono, also used by the result
  grid), Nerd Font icons found automatically, mouse, IME and dead keys, restart
  after `:qa` or a crash.
- Pastes like a terminal: Ctrl+Shift+V / Shift+Insert / middle click (primary
  selection) on Linux, Cmd+V on macOS, sent as a bracketed paste (`nvim_paste`);
  `[editor] bracketed_paste = false` hands them to Neovim instead.
- Cursor shape and blinking follow `guicursor` (no app-level blink setting); the
  cursor stays solid while typing, is a hollow block while the editor is not
  focused and does not blink with `prefers-reduced-motion`. Moves and shape
  changes animate smoothly (a smear, `[editor] cursor_animation`), also off with
  reduced motion.
- Starts on a read-only welcome page (start screens of popular plugins are
  closed): where SQL runs, how to open or create a SQL file, the configured run
  keys. Opening a file replaces it; `vim.g.querymoon_welcome = false` keeps an
  empty buffer instead.
- Closing the app (or restarting the editor) saves modified files first and quits
  Neovim cleanly; if something cannot be saved, the app stays open and Neovim
  shows why. Nothing is discarded silently.

### Connections and tree
- PostgreSQL, MySQL / MariaDB and SQLite connections, created and edited in a dialog or by hand
  (`connections/<id>/connection.toml`); passwords in the OS keychain, an
  environment variable, or asked for when connecting and kept until the app quits
  (a rejected password is asked for again).
- Tree: connection → (PostgreSQL: databases →) schemas (MySQL: databases) →
  tables / views / functions / procedures / sequences (where the engine has them;
  materialized views with the views, own icon) → Columns / Indexes / Constraints /
  Triggers folders, next to the connection's SQL files. Functions, procedures,
  sequences and triggers are leaves with a detail (signature, type, when a
  trigger fires). Indexes show their columns or expressions and
  markers (primary key, unique, method, partial `WHERE`); constraints (primary
  key, foreign keys with target and actions, unique, check, exclusion) their
  columns, target or condition; columns mark primary and foreign keys. Views
  have only Columns (PostgreSQL materialized views also Indexes). Changes on disk appear immediately.
- Open SQL files from the tree; the tree follows the active buffer; new SQL files
  per connection; rename, duplicate and delete SQL files from the tree (an open
  buffer follows a rename, keeping unsaved changes, and is closed on delete).
- The DDL of a table, view, routine, sequence, index, constraint or trigger from
  the tree: shown read-only in a floating window in Neovim, copied, saved to a
  new SQL file, or appended to one of the connection's SQL files (into its
  buffer when it is open, as one change to undo).
- OS shortcuts in the tree: copy, cut and paste SQL files through the system
  clipboard (between connections and with file managers; a taken name is asked
  for), F2 renames, Delete deletes, copy a database object's name.
- Search above the tree (`/`, Ctrl+F): fuzzy, finds connections and, in connected
  connections, SQL files, schemas, tables and views (also not yet loaded ones from
  the schema catalog). Ctrl+N and Ctrl+P cycle through matches. Enter and F3
  also advance, with Shift to go back.
  Never connects.
- Move focus between the connection tree, editor and results with Alt on
  Linux or Ctrl+Cmd on macOS plus H/J/K/L. P with the same modifiers switches
  back to the previous pane. Each shortcut can be changed or disabled.
- The connection tree, result grid and EXPLAIN tree share Vim navigation and
  show shortcuts with `?` or a header button. The tree and editable grid open
  their context menus with `m`, Shift+F10 or the Menu key.
- The tree remembers its expanded and selected nodes per working directory across
  restarts; under a connection they come back once it is connected (startup never
  connects).
- Default schema per PostgreSQL connection, default database per MySQL connection,
  chosen in the tree.
- PostgreSQL: the server's databases are a tree level above the schemas; the
  active one is marked and expands. Switching to another (double-click, Enter or
  context menu) reconnects the connection's session for every buffer of it, until
  the app restarts or the connection is saved (`connection.toml` is unchanged); an
  open transaction is settled first. The connection header shows the database.

### Running SQL
- Recall SQL for the current connection with `:QuerymoonHistory`. Pick the latest
  of each statement or browse all executions with `!`. Choosing inserts SQL
  without executing it. History can be cleared, limited or disabled.
- Explain one statement in a keyboard-navigable Execution Plan tab. Analyze
  executes a trusted read-only query on PostgreSQL, MySQL 8.0.18+ and MariaDB.
  SQLite provides estimates only. Both commands use a separate session.
  Inspect operation details, switch to raw output or copy without rerunning.
- Run the statement under the cursor, a selection or the whole file (keymaps,
  commands, code actions); several statements give several result tabs.
- Running where nothing can run (a buffer without a file, a file outside a
  connection's `sql/` folder) says why and what to do instead.
- Results belong to the buffer that ran them; large results are paged and load
  on scroll; cancel from Neovim or the panel.
- Each statement of the latest run shows its state (queued, running, done,
  failed, skipped) in the sign column until the file runs again or the
  statement is edited; glyphs configurable, Nerd Font icons when installed.
- Transactions per connection: a connection's buffers share one session, so they
  share one transaction. The connection header above the editor shows the
  current buffer's connection with an Auto-commit toggle (on by default, per
  session), a "Transaction open" / "Transaction failed" indicator and Commit /
  Rollback buttons ("No connection" for other buffers: the strip keeps its
  height, so switching buffers never resizes the editor); the same from Neovim (commands and keymaps). With
  auto-commit off a run opens a transaction that stays open until Commit or
  Rollback. The state comes from the database; a transaction lost with its
  connection shows as lost (until rolled back, also by running a lone
  `ROLLBACK`), never as committed; lost while the commit was on its way, the
  commit's outcome is reported as unknown (check the data).
  Disconnecting, saving or deleting the connection, or quitting with an open
  transaction asks to commit, roll back or cancel.

### Diagnostics and intelligence
- Errors and warnings while typing, checked by the database without running.
- Run failures as diagnostics on the failing statement.
- Schema-aware completion (aliases, CTEs, subqueries, DDL column lists), hover with column types,
  keys and comments, go to definition reveals the table in the tree.
- Formatting (file, range, statement), whitespace only: line breaks by syntax,
  never by width.

### Offline help
- `:help querymoon` opens the bundled manual, with links to GUI topics and
  individual help tags for commands and `<Plug>` mappings.

### Result grid
- Virtualized grid with type-aware cells, resizable and reorderable columns,
  row detail view with formatted JSON.
- The resizable row-number column stays pinned at the left edge when scrolling
  horizontally.
- Sorting re-runs the statement with `ORDER BY` (correct for the whole result);
  only read-only statements are run again (sort, export).
- Vim-like keys inside the grid; select cells, rows or columns, or select a
  rectangle by dragging or Shift-clicking.
- Editing cells of results from one table with its primary key (SQLite: rowid):
  inline in the grid, `NULL` included; Save shows the `UPDATE` statements in a
  Neovim floating window to apply or abort. Rows match by key and their loaded
  values (a row changed meanwhile saves nothing); the statement runs again after.
- Copy as TSV (default), CSV or JSON Lines (values as the grid shows them, long
  ones cut); export of the full result to a file, streamed, values in full, in
  the current sort order.

### Theme
- Colors derived from Neovim highlight groups, live on `:colorscheme`;
  overrides in `config.toml`.

## Non-goals

- Windows (for now; tracked as an idea).
- Bundling Neovim: it is a system dependency.
- An in-app updater: updates come through the package manager.
- Filtering in the result grid: write a `WHERE` clause instead.

## Where to go next

- [Architecture](architecture.md): how the pieces fit together.
- [Decision records](decisions/README.md): why things are the way they are.
- Planned work and ideas: [GitHub issues](https://github.com/bomgar/querymoon/issues).
