# Architecture

## Overview

querymoon is a [Tauri](https://tauri.app/) v2 application: a Rust core and a
React + TypeScript frontend in the system webview. Neovim runs as a child process
(`nvim --embed`); the app is both its UI (msgpack-RPC, `ext_linegrid`) and its SQL
language server (LSP over a private Unix socket).

```
 ┌──────────── Tauri app (Rust) ──────────────┐        ┌─ Webview (frontend) ─┐
 │  nvim UI bridge  ◄── msgpack-RPC ──► nvim  │◄──────►│ editor grid (canvas) │
 │  SQL language server ◄── LSP ──────► nvim  │ events │ connection tree      │
 │  DB driver layer (pg, mysql, sqlite)       │◄──────►│ result tables        │
 │  connection/config store, theme service    │        │ theme (CSS vars)     │
 └────────────────────────────────────────────┘        └──────────────────────┘
```

The language server, the database layer and the UI bridge share state in-process
("which connection is this buffer bound to", "deliver this result set to the
result panel").

## Crates and frontend

| Part | Responsibility |
|---|---|
| `crates/app` (`querymoon`) | Tauri app: startup glue, Tauri commands (thin wrappers), editor lifecycle, connection manager, execution (runs, paging, cancel), editing result cells, exports, theme, settings, file watcher |
| `crates/nvim` (`querymoon-nvim`) | Find and version-check Neovim, spawn it, UI session (nvim-rs), redraw parsing and grid model; the embedded Lua plugin in `runtime/` |
| `crates/lsp` (`querymoon-lsp`) | In-process language server (tower-lsp-server): documents, connection binding, `querymoon.run`/`querymoon.cancel`/commit/rollback/apply or abort edits, diagnostics, SQL analysis, completion/hover/definition, formatting; the app implements its `Executor` trait |
| `crates/db` (`querymoon-db`) | `connection.toml` schema, working-directory store, keychain secrets, drivers (PostgreSQL, MySQL / MariaDB, SQLite), statement splitter, paged execution (result columns know their table column), checks, schema catalog, CSV/TSV/JSON Lines writers |
| `crates/testdb` (`querymoon-testdb`) | Dev-dependency only: starts the database servers for the tests in containers (ADR 0049) |
| `ui/` | React frontend: editor canvas, connection tree and dialogs, result panel, theme as CSS variables. `ui/src/backend.ts` is the only place that calls Tauri commands; the types it exchanges are generated from the Rust types (below) |

[ADR 0035](decisions/0035-typescript-types-from-rust.md) explains the wire types.
`just bindings` derives `CommandName` from the same registration list as Tauri
and generates payload types from Rust. Argument keys still need integration tests.

App icons use named imports from `@tabler/icons-react` and inherit theme colors
([ADR 0048](decisions/0048-tabler-icons.md)). Tree object mappings live in
`ui/src/tree/icons.tsx`.

The shared `ui/src/connections/Modal.tsx` uses Radix Dialog for keyboard navigation,
focus containment and stacked prompts. The app restores focus to the previous
control when a prompt closes. See [ADR 0042](decisions/0042-radix-dialog.md).
Dialogs keep form state locally. Connection and SQL file name dialogs show
field errors after the first attempt and keep backend errors until a valid
retry. The connection dialog locks fields during tests, saves and file selection.

The tree and grid pass their target coordinates and action groups to
`ui/src/tree/ContextMenu.tsx`. Radix Menu positions each level in a portal and
handles keyboard navigation. See [ADR 0043](decisions/0043-context-menus.md).

## Startup

1. Read `config.toml` once (missing → defaults, invalid → defaults plus a visible
   problem) and resolve the working directory.
2. Create a private runtime directory (`$XDG_RUNTIME_DIR/querymoon-<random>/`, else
   the temp dir; created exclusively with an unpredictable name, mode 0700, owner
   and mode verified), write the Lua plugin and native help (including
   `doc/tags`) into it and start the language server on a Unix socket there.
   Each instance holds an exclusive lock on
   `<dir>/lock` for its lifetime (released by the kernel however the process ends);
   directories of our own whose lock is free are removed. Other users' entries are
   never touched.
3. Spawn Neovim with the working directory as cwd and a `PATH` that extends the
   inherited one with nvim's directory and well-known install locations (macOS GUI
   apps inherit a minimal `PATH`). `--cmd` sets
   `vim.g.querymoon = true` and prepends the runtime to `runtimepath` before the
   user config runs; socket and runtime paths are passed as environment variables,
   never spliced into commands.
4. Attach as a UI and keep the session (input works from here on), then read
   Neovim's state and call `require("querymoon")._attach(...)` over RPC: the
   plugin starts the LSP client for `sql` buffers, sets keymaps from
   `config.toml`, reports the active buffer and the theme, closes start
   screens and shows the welcome page in a blank start buffer (decision 0026).
   Neovim answers these requests only after the user's config ran and not while
   it waits at a prompt (e.g. "-- More --" from a config that prints a lot).
   `await_past_prompts` polls `nvim_get_mode` (answered even then): at a prompt the
   status becomes `prompt` and the frontend shows the grid so the user answers it;
   otherwise after 5 s without an answer the editor becomes ready anyway (logged);
   the plugin attach still runs to completion in a task of its own once Neovim
   answers (#126).

## Closing

A window close (`CloseRequested`) or app exit request (`ExitRequested`, e.g.
Cmd+Q) is prevented first (`closing.rs`). On macOS, the app menu's Quit is our own
item that requests the exit (the default one terminates the app without a
request); the editor leaves Cmd+Q, Cmd+H, Cmd+Option+H, Cmd+M and Ctrl+Cmd+F to
the menu instead of sending them to Neovim (`keys.ts`). The app runs `querymoon/save.lua` over
RPC: it writes every loaded, modified buffer of type `""`/`acwrite`, then
`:qall`, so no swap files remain, and the app exits. If a buffer cannot be written
(no name, read-only, write error, failing write hook), Neovim keeps running, shows
the first such buffer and an error, and the app stays open. Neovim at a prompt
also keeps the app open; a Neovim that does not answer within 5 s is killed and
the app closes (logged). Restarting the editor saves the same way first. An exit
without a request (macOS: Quit from the Dock, logging out) saves in `RunEvent::Exit`
before the process ends, without asking anything. See decision 0024.

## Editor rendering

`redraw` notifications are parsed in Rust into a grid model (cells, highlights,
cursor, modes). Changed rows (full content as highlight runs) go to the frontend
through a Tauri `Channel`; the frontend draws them on a canvas 2D. Input goes
through a hidden textarea (keys, IME) and pointer events (mouse). The frontend
measures the pane and asks Neovim to resize the grid when the cell count changes.
The font comes from `guifont`, else the bundled JetBrains Mono (`ui/src/fonts.css`,
loaded before measuring); the editor's font list is also the CSS variable
`--font-mono` that the result grid uses, and its size reaches the grid through
`onFontSize` and `uiSizes.ts` (ADR 0037).
Keys, pastes, mouse and resize enter one ordered queue per Neovim session that a
single task drains, so they arrive in the order they were sent. The terminal paste
shortcuts and (Linux) middle click are caught in the frontend (`keys.ts`,
`mouse.ts`) unless `[editor] bracketed_paste = false`; the backend queues the
paste, and when its turn comes reads the clipboard or primary selection
(`clipboard.rs`, arboard, off the async threads) and sends it with `nvim_paste`,
so keys typed right after it cannot overtake it. `nvim_paste` does not block at a
prompt (Neovim rejects the paste there). No Neovim request is
awaited under the session lock; files opened from the tree are opened scheduled
inside Neovim, so a prompt (e.g. a swap file) appears in the editor.
Attaching sends a snapshot first; frames may repeat but are never lost.
The cursor in each frame carries the mode's shape and `guicursor` blink timing;
the blink cycle lives in the frontend (`ui/src/editor/blink.ts`) and redraws only
the cursor cell (its row redrawn clipped to the cell). No timer runs while the mode
does not blink, the editor is unfocused (hollow cursor), the window is hidden or
reduced motion is requested. With `cursor_animation = "smear"` (default, decision
0031) the grid canvas draws no cursor: a transparent overlay canvas draws it as a
four-cornered shape whose corners move independently towards the cursor's
rectangle (`ui/src/editor/cursorAnimation.ts`, pure). Frames run only while a
move is in progress, and each frame clears only the area drawn before.

Status values the frontend needs (editor status, theme, …) follow one pattern: the
backend keeps the latest value (command) and pushes changes (event); the frontend
subscribes first, then fetches, and ignores a fetch older than an event.

## Connections

Each connection is `<working_dir>/connections/<id>/connection.toml` with a `sql/`
directory; a SQL file's connection follows from its location. The app edits TOML
with `toml_edit`, keeping comments. A watcher reports changes on disk to the tree;
it watches the whole working directory and filters to `connections/`, so it
survives that directory being deleted and recreated (e.g. by `git checkout`) and
works when it does not exist yet.

SQL files are renamed, duplicated and deleted from the tree by name within a
connection's `sql/` (`sql_files.rs`; new names are normalized like new files and
never replace an existing one). The app changes the file on disk, then the
plugin makes the buffer follow (`file_renamed` / `file_deleted`, scheduled like
opening a file): a renamed buffer is renamed with `:file` and re-read, keeping
unsaved changes, and its querymoon client is detached and attached again, since
Neovim's LSP client keeps the URI it attached with; a deleted file's buffer is
wiped. The language server sees close and open (ADR 0034).

Copy and cut put a SQL file on the system clipboard as a file (`clipboard.rs`,
`FileClipboard`, which remembers the cut file). On Linux it writes with GTK on
the main thread, offering GNOME's copied-files format, a URI list and text, and
on macOS with AppKit. It reads with arboard and checks the GTK offer or
macOS pasteboard change count before treating a paste as a move.
Paste is two steps: `sql_files_paste_plan` reads the clipboard's files and says
which are SQL files and which names are taken in the target `sql/`. Then
`sql_file_paste` copies or moves one file, with the name the user chose for a
taken one (`sql_files::paste`). A move makes the buffer follow like a rename
(ADR 0039).

A connection session has **two database connections**: a *metadata* connection
(tree, live checks, catalog) and an *execution* connection (runs). Metadata work
never waits behind a running query or an open result. Exports use a third,
separate session.

The connection tree and result grid share `ui/src/useVirtualRows.ts` (ADR 0041).
TanStack Virtual tracks the vertical viewport and overscan. The tree maps keys
to display indices after inserting loading and error rows. Keyboard navigation
uses the original flattened nodes. The grid accounts for its sticky header and
requests more rows based on the visible range. The row headers and corner cell
use CSS sticky positioning within the same scroll container and share a column
width with the rest of the table layout.

The tree loads one level per expansion. [Connections](../crates/app/src/connections.rs)
groups nonempty schema children and uses relation metadata to decide which
folders to show without extra queries. Go to definition expands through the
relation and leaves its folders closed. See the [driver interface](../crates/db/src/driver/mod.rs)
and engine tests for [PostgreSQL](../crates/db/tests/postgres.rs),
[MySQL and MariaDB](../crates/db/tests/mysql.rs) and [SQLite](../crates/db/src/driver/sqlite.rs).

**DDL of tree objects** (ADR 0040): the menu names the object as a
`DdlObject` (`ddlTargetOf` in `ui/src/tree/model.ts`: leaves take schema and
relation from their parent row). `Session::ddl` returns statements per engine
(`driver/ddl.rs`; `pg_ddl.rs` builds PostgreSQL's from the catalog,
`my_ddl.rs` uses `SHOW CREATE`, `sqlite_ddl.rs` reads `sqlite_schema`).
`crates/app/src/ddl.rs` and the `ddl_*` commands show it (the plugin's
`show_sql`, a float like the edit preview), copy it, write a new SQL file, or
append: the plugin's `append_to_file` changes a loaded buffer and reports
whether it did; otherwise the app appends to the file. The submenu of SQL
files loads them when it opens (`ContextMenu` submenus).

**Pane focus** is handled by `ui/src/layout/PaneNavigation.tsx` during key
capture on the window, before the editor input and local shortcuts, so it also
works when nothing has focus. `Pane` keeps focus when its focused content is
replaced. Rust resolves `[panes]`
and sends the bindings in `WorkspaceInfo`. Focus events track the previous pane
and last right-hand pane. Each pane marks its primary focus target with
`data-pane-target`. See [ADR 0050](decisions/0050-pane-navigation.md).

**Panel shortcuts** stay on the focused view. `ui/src/panelKeys.ts` maps Vim
keys to navigation keys and shares labels with `ShortcutHelp.tsx`. Each view
tracks its own pending sequence and clears it on blur. The header button and
`?` open the same Modal. See [ADR 0046](decisions/0046-panel-shortcuts.md).

**Tree search** (`ui/src/tree/search.ts`, `useTreeSearch.ts`) is frontend-side
over a list of entries in tree order, built when a search starts and whenever the
connection list changes: every connection's name, and for connected ones their
SQL files (`Connections::children` of the SQL folder) and the `catalog_outline`
command (`search.rs`: schemas, tables then views per schema from the cached
`Execution` catalog, plus the active database), which returns nothing for a
connection without an open session, so searching never connects. Each entry
carries the row key it is shown at and the keys to expand, built with the
tree's own `childKey`; a jump uses the same reveal as go to definition. Matching
is a case-insensitive substring, else subsequence match.

**Switching the database** (PostgreSQL, ADR 0029): `Connections` keeps a switched
database per connection in memory, applied to the config whenever a session is
opened (`active_config`), so the shared session, live checks and exports all use
it; the cached `Open.config` stays the `connection.toml` one, so the file watcher
does not mistake a switch for a change. `connection_switch_database` cancels a
running query (`Execution::cancel_connection`) and closes the session; the
closed-listeners clear the open result and catalog and publish the session state,
whose `database` the connection header shows. Saving, deleting, a changed
`connection.toml` and restarting go back to the configured database.

**Passwords typed in the app** (ADR 0028): connecting resolves the password
source (`Connections::open_session`); a `prompt` source without a known password,
or a password the server rejected (`ConnectError::auth_failed`; `prompt` and
`keyring` only), asks through `passwords::Passwords`: it emits a
`password-request` event, joins concurrent waiters for the same connection into
one request, and wakes them when the frontend answers (`password_answer`; `None`
fails them with "no password given"). Answers are kept in memory per connection
and server (user, host, port); only a `keyring` connection's answer may update the
keychain. Saving a `prompt` connection with a password from the connection dialog
keeps it the same way (`PasswordChange::Remember`). Background work uses `Sessions::background_session`, which never
asks and yields `None` while no password is known.

**Password commands** ([ADR 0051](decisions/0051-password-command.md)): a session of a
`command` source holds `Credentials::Tokens` instead of a password, so every connection
it opens later (execution, reconnect, MySQL's `KILL QUERY`) uses the current token. The
driver asks for another one once when the server rejects the login
(`ConnectError::login_rejected`); `Asking::Never` only uses a token in memory.
`tokens::Tokens` keeps tokens per connection, server, TLS mode and command and lets concurrent
actions share a run. A pending run waits for `password_command_approve` with its
run ID before `password_command::run` executes the program. Approval is in memory
for that connection, server, TLS mode, command and working directory. The watcher
revokes tokens and approvals for removed or replaced commands even after disconnect.
Unsaved Test commands stay independent of file changes.
The tree reloads a connection whose files changed with `connection_reload_children`,
which never runs a command. A connect failure is kept with the configuration that failed
and forgotten once `connection.toml` says something else. `password-command` events
show the run in the window, and `password_command_cancel` ends it. Exiting ends all runs.

A session closes when the connection is disconnected, saved, deleted, or its
`connection.toml` changes on disk. The connection manager then notifies its
dependants in one place (`Connections::on_closed`): the execution layer drops the
connection's catalog, its open result and a remembered check failure. Closing also
covers a connect still in flight (slow server, password dialog): when it finishes,
its session or error is discarded (`CLOSED_WHILE_CONNECTING`; background work just
gets no session), so it cannot bring
back a closed connection or the database switched away from. The watcher only finds
open sessions, so `connection.toml` is compared again after every login, also for the
separate session of an export.

## Query history

The language server keeps the source slice for recall alongside the statement
sent to the driver. The slice of a `fileformat=dos` buffer gets `\n` line
endings; the client sends the length of the first line, which shows them.
The app records each attempted user statement in `history.rs` on a blocking
worker (ADR 0047). Opening an older history file normalizes
its entries once, tracked in `user_version`. The `querymoon/history` LSP
request resolves the document binding for list, all and clear operations.
The Lua picker inserts the chosen SQL with one Neovim buffer edit.

## Running SQL

1. A keymap or code action sends `workspace/executeCommand` `querymoon.run`
   (`statement`, `selection` or `file`) to the language server.
2. The server splits the text into statements (dialect-aware: quotes, comments,
   dollar quoting, trigger bodies) and calls the app's `Executor`.
3. The app runs the statements one by one on the execution connection (one run per
   connection at a time) and emits query events; the result panel keeps results
   per buffer. A run that cannot start replaces the buffer's results, unless its
   run is still going on: then it stays and the rejection is a passing notice.
   A per-statement callback emits `DatabaseMessage` events tagged with the run
   ID. It stays with the open result through paging. PostgreSQL's socket task
   polls for notices during execution. The MySQL/MariaDB worker reads the final
   packet's info and retrieves warnings before taking the next command,
   including after a server error (ADR 0030). SQLite has no corresponding
   channel. The UI appends messages in arrival order to the buffer's matching
   run and ignores superseded runs. It batches up to 128 consecutive messages
   for one run over 32 ms, flushing before another event. The pane keeps the
   latest 500 messages and counts older entries omitted (ADR 0010).
4. The first page of a result arrives at once; more pages are fetched on scroll.
   The UI matches page responses and errors by run, statement and result ID.
   A sorted rerun keeps the run and statement but replaces the result ID.
   PostgreSQL uses the simple query protocol with client backpressure (values
   arrive as text); MySQL the text protocol, its execution connection owned by a
   task that keeps the open result between commands (`driver/my_exec.rs`; closed
   early with `KILL QUERY`); SQLite keeps the open statement on a worker thread. A
   connection has one open result: the next statement on it, a minute without
   scrolling or the session closing closes it, and the panel is told
   (`ResultClosed`) and keeps the loaded rows as the result. Data-modifying statements (`... RETURNING`)
   are read to the end at once (at most 10 000 rows kept, the rest counted), so
   they commit and release their locks. Cells are cut for the grid; export asks
   for full values. PostgreSQL `COPY ... FROM STDIN` / `TO STDOUT` would switch
   the connection into the copy sub-protocol, which the simple query stream cannot
   follow: such statements are recognised from their tokens (`split::copy_stream`)
   and refused before anything is sent, and live checks report them.
5. Progress is reported with `$/progress`; failures become diagnostics on the
   failed statement and are shown in the panel. Cancel is repeated until the run
   stops. The connection counts as running from before its session connects, so
   a cancel while connecting stops the run before its first statement.
6. Each statement's state goes to Neovim as the custom `querymoon/runState`
   notification (`lsp/src/run_state.rs`, from the progress and the outcome;
   first sent when a statement starts). The plugin's `signs.lua` shows it as
   extmark signs and drops a statement's sign when its text is edited
   (decision record 0033).

## Execution plans

`querymoon.explain` and `querymoon.explainAnalyze` use the LSP run planner
for one statement. The app claims the connection and arms cancellation on a
fresh session. The app closes a shared-session cursor only when its buffer's
grid is replaced. Other buffers can fetch pages while a plan runs.
The DB crate's `explain` module validates the request, selects
the engine prefix, removes its length from error positions and reads full pages.
It parses PostgreSQL JSON, MySQL JSON or TREE, MariaDB JSON and SQLite
node/parent rows. A plan variant of `StatementResult` delivers the raw response
and tree to `PlanView` through the buffer's normal event stream (ADR 0044).

## Writes without WHERE

Before a run the language server looks for `UPDATE` and `DELETE` without `WHERE`
in the planned statements (`unfiltered.rs`, `split::unfiltered_writes`) and asks
the executor how the connection treats them (`write_check`: `unfiltered_writes`
in `connection.toml`, or "Remember for this session"). To ask, it sends the
client the `querymoon/confirmRun` request; `confirm.lua` shows the prompt and
answers. The run then carries the confirmation with a fingerprint of the
connection (config, active database, sessions ended so far). The execution
rejects it if that changed meanwhile, and keeps a remembered answer only for
that fingerprint (`execution/unfiltered.rs`, ADR 0056).

## Transactions

Per connection session (ADR 0027). The execution keeps auto-commit and the last
known transaction state per connection and publishes them as `SessionState`
(`session-state` event, `session_state` command) for the connection header
above the editor (`ui/src/session/`). With auto-commit off a run first opens a
transaction if the database reports none. After every run, every fetch that ends
a result and every commit/rollback the state is read from the driver
(`Session::transaction_state`: SQLite `is_autocommit()`, PostgreSQL a
timestamp probe, `25P02` = failed, MySQL the `SERVER_STATUS_IN_TRANS` flag of a
`DO 0` probe's OK packet). On PostgreSQL an open result inside a
transaction is guarded by a savepoint, so closing it early does not fail the
transaction. When the execution connection is lost while a transaction was open
on it (as last known; `driver/watch.rs`, kept current also by each statement of a
run: MySQL's OK-packet status flags, a PostgreSQL probe after transaction
control statements), the state becomes `lost` wherever the
loss is noticed, and stays until rolled back: commit, statements and edits are
refused with `LOST_TRANSACTION` instead of reconnecting silently. A run of a
lone plain `ROLLBACK` (`split::plain_rollback`) then acts as Rollback. Lost
while a commit (Commit, or a typed `COMMIT`/`END`) was on its way, the
transaction is not `lost` but over with an unknown outcome
(`COMMIT_OUTCOME_UNKNOWN`).
Commit/rollback come from the header (`transaction_end`) or Neovim
(`querymoon.commit`, `querymoon.rollback`, `querymoon.toggleAutoCommit` LSP
commands; `Executor::transaction`). Actions that end a session ask first
through the frontend's `TransactionGuard` (React context); on quit the
`CloseGuard` holds the request back and emits `quit-open-transactions`, and the
frontend calls `app_quit` once the transactions are ended.

## Diagnostics and intelligence

- **Live checks:** shortly after typing stops, changed statements are prepared
  (PostgreSQL, MySQL) or compiled (SQLite) on the metadata connection; syntax errors are
  errors, other problems warnings. Results are cached by statement text; a run
  discards them (and those of checks still in flight) and checks again. Run
  failures (of a statement or a selection) stay attached to the text that ran,
  following edits around it, until that text changes or the next run.
- **Analysis:** a tolerant, token-based analysis behind the `SqlAnalysis` trait
  finds the completion context and the reference under the cursor in incomplete
  SQL (aliases, CTEs, subqueries, DML targets, `CREATE INDEX … ON` and
  `REFERENCES` tables for their column lists, the `ALTER TABLE` table).
- **Formatting** (`format/`): the lexer's layout mode (comments as tokens,
  PostgreSQL dollar quotes whole), statements from the splitter, a layout pass per
  statement (line breaks and indentation by syntax), then a check that the tokens
  are unchanged; the result is minimal whitespace edits. "Format statement" /
  "Format selection" code actions run the plugin's client command
  `querymoon.format`, which asks for `rangeFormatting` with the buffer's
  indentation (decision record 0038).
- **Catalog:** schemas, tables/views with columns, functions and the search path,
  loaded at once per connection, cached by the app, reloaded after DDL, on
  Refresh and when the connection's session closes. Completion, hover and definition combine analysis and catalog;
  definition asks the app to reveal the table in the tree.

## Result panel

A reducer over query events keeps runs and result sets per buffer; the grid is a
virtualized table. Sorting, copy and export are backend operations. The backend
keeps the statements of each buffer's last run (text, connection, read-only flag,
current sort); the panel refers to them by run id and statement index and never
sends SQL (ADR 0025). Only read-only statements (`split::read_only`) are sorted or
exported.

- **Sort** re-runs the statement wrapped as
  `select * from (<sql>) as querymoon_sorted order by <n>`.
- **Copy** sends a single cell as text. For rows, columns and rectangular ranges,
  the grid picks the loaded values in display order, including edits and clipping.
  The backend formats them with the same Rust writers as export and puts the
  result on the clipboard.
- **Export** asks for a file (backend dialog), re-runs the statement with its
  current sort on its own read-only session and streams pages into a unique
  temporary file beside the destination. The completed file is renamed into
  place atomically. The panel keeps exports by run and
  statement (`useQueryResults`), so progress, Cancel and the outcome survive
  switching statements or buffers.

- **Editing cells** (ADR 0032): result columns carry their origin from the driver
  (kept in the backend, not sent). When a result is shown the panel asks whether
  it can be edited (`result_editability`: one table, its primary key in the
  result; `editing.rs` decides, `execution/edits.rs` asks the database once per
  result). Save sends the loaded and new values per row (`result_prepare_edits`);
  the backend writes the `UPDATE`s and keeps them under an id, by which
  `result_show_edits` has the Lua plugin show them in a floating window. Its keys send `querymoon.applyEdits` /
  `querymoon.abortEdits` to the language server, which calls the `Executor`: the
  app runs them in the connection's session (own transaction, or a savepoint in
  an open one), requires one matched row each, and reports `edits*` query
  events with that id; after `editsApplied` the panel re-runs the statement. The
  grid's `EditPhase` (`model.ts`) and the transitions across the three sides are
  in ADR 0055. Lua tracks each answer by review and client id until
  LSP replies. If dispatch fails, LSP rejects the request or the client exits
  before replying, Lua reports the closed preview over Neovim RPC. This can
  only abort a still-waiting review with that id.

The webview runs under a strict content security policy (`tauri.conf.json`:
only the app's own scripts, styles, images and fonts, `connect-src` only Tauri
IPC); violations are forwarded to the app log.

## Theme

The plugin reads Neovim highlight groups (`Normal`, `NormalFloat`, `Comment`,
`WinSeparator`, `Title`, `Visual`, `Pmenu`, …) on attach and on every
`:colorscheme` and sends them to the app, which maps them to theme tokens, applies
`[theme]` overrides and pushes them to the frontend as CSS variables.

Component styles live beside their React components in `*.module.css` files
([ADR 0045](decisions/0045-css-modules.md)). The entry point loads `fonts.css`
and `styles.css` first for fonts, theme defaults, base rules and shared controls.

`styles.css` also defines the spacing and size tokens
([ADR 0053](decisions/0053-spacing-tokens.md)), independent of the colorscheme:

| Relationship | Token | Example |
| --- | --- | --- |
| Parts of one control | `--gap-icon` | Checkbox and label, icon and text |
| Controls in the same group | `--gap-control` | Commit and Rollback |
| Independent groups | `--gap-group` | Copy options and Export actions |
| Horizontal pane edges | `--pane-inset` | Heading, search, toolbar and footer |
| Vertical section padding | `--section-inset` | Above and below messages |

Use these roles for recurring relationships and the `--space-1` to `--space-9`
scale for local spacing. The parent owns spacing: `gap` between siblings,
`padding` around content, no child margins on top. `.toolbar-group` groups
controls and draws a divider before the group, `.button-group` joins controls
that act as one. Explain off-scale spacing beside the rule. Heights repeated across
components are separate: `--heading-height`, `--toolbar-height`
and `--control-height`. Borders, outlines, icons, tree indentation, cell padding and
Neovim cells keep their own dimensions.

UI text has one size, `--text-size`, which rules inherit. Only dialog titles are
larger (`--title-size`). Result cells, row details, messages and plans use the editor's
size, `--mono-size`, and result rows have their own height, `--grid-row-height`. The UI sizes and those heights scale with `--ui-scale`,
`font_size` in `[ui]` (points, like `guifont`) relative to
the 9.75 pt (13 px) the stylesheets are written for. The default is 11 pt. Spacing does not
scale. `App` takes the setting from `WorkspaceInfo`, and `uiSizes.ts` derives the scale and
the whole-pixel row height. It sets both as CSS variables and provides them to the virtualizer and the column
widths through `UiSizesContext`, so code and CSS use the same row height
([ADR 0041](decisions/0041-virtual-rows.md)). Set secondary text apart by color or weight, not by size.

Strips side by side share a height, so their rules form one line: the tree search
and the connection strip, the row detail's header and the grid's header row.
The connection strip has a fixed height, so it never resizes the editor. Its
texts shrink first in a narrow pane. The result toolbars wrap between groups.
`AppLayout` puts the results pane on whole pixels, because WebKit lets rows show
through above a sticky header that starts on a fraction.

## Application log

A tracing layer applies `QUERYMOON_LOG`, writes the same compact line to
stdout and the daily file, and counts warnings and errors ([ADR 0052](decisions/0052-app-log.md)).
The backend retains the current counts so startup events reach the status bar
even when they precede the webview. Its button and `:QuerymoonLog` use the same
backend operation to open the file read-only in Neovim and clear the counts
on success. The scratch buffer uses Neovim’s `log` filetype for highlighting.
Events received while opening remain counted. A failed button
action shows an alert above the bar and keeps keyboard focus.

Application tracing events use readable messages. Put untrusted driver
errors, RPC responses and other sensitive values in a separate `sensitive`
field. Only the message of such events reaches either output. For frontend
and dependency events and database events below warning level, both
outputs omit payloads entirely. `tracing-log` restores
the original source metadata for bridged records, whose payloads stay
excluded even when their target matches an application crate.

## Files and paths

| What | Where |
|---|---|
| Config (read once at startup) | `$XDG_CONFIG_HOME/querymoon/config.toml` |
| Working directory (connections, SQL files) | `working_dir`, default `$XDG_DATA_HOME/querymoon`; `QUERYMOON_WORKING_DIR` overrides it for one run |
| Application log (local date, latest seven files) | `$XDG_STATE_HOME/querymoon/querymoon.YYYY-MM-DD.log` |
| Query history per workspace and connection | `$XDG_STATE_HOME/querymoon/history.sqlite` |
| Remembered UI settings (copy format, header) | `$XDG_STATE_HOME/querymoon/state.toml` |
| Remembered tree (expanded and selected nodes), per working directory | `<working-dir>/.querymoon/tree.json` (folder ignored by git) |
| Runtime (LSP socket, Lua runtime) | `$XDG_RUNTIME_DIR/querymoon-<random>/` |
| Secrets | OS keychain (service `querymoon`, account = connection directory), an env var, or memory only (`prompt`, tokens of a `command`). `QUERYMOON_SECRETS=memory` requires a new workspace and state directory under the private runtime directory and bypasses the keychain. |
| Webview data | `$XDG_DATA_HOME/dev.querymoon.app` |

XDG paths are used on Linux **and** macOS.

Only the settings dialog writes `config.toml` ([ADR 0054](decisions/0054-settings-dialog.md)).
`ui/src/settings/` shows what `crates/app/src/settings.rs` reads from the file each time
the dialog opens and sends back the changed settings with the text it was given. The
backend checks the values, refuses to save if the file's text is different by then, and
edits only the changed keys. The running app keeps the config from startup. The
`:QuerymoonSettings` command is registered with `:QuerymoonLog` and reaches the
frontend as a `settings-open` event.

## Testing

`just check` runs the [local gates](../justfile), including `just contracts`
for crate dependencies, production CSP, component styles, decision records and
offline help. [CI](../.github/workflows/ci.yml) runs the same gates. The
PostgreSQL, MySQL and MariaDB tests start their servers in containers through
[testdb](../crates/testdb/src/lib.rs) (ADR 0049): one of each per test binary, on
random ports on `127.0.0.1`. Ryuk also publishes its port on loopback and removes the
servers when the process ends. The tests need Docker,
or Podman with `DOCKER_HOST` set to its socket, and fail without it unless
`QUERYMOON_SKIP_SERVER_TESTS=1` skips them (macOS CI). SQLite runs in process and
editor tests use real headless Neovim with isolated XDG directories.

## Releases

See [releasing.md](releasing.md). Packaging decisions: [ADR 0022](decisions/0022-packaging-and-distribution.md).
