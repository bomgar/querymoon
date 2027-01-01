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
  control. Secrets never go into those files. Disposable runs use a fresh
  workspace marked for deletion on exit in the status bar.
- **The database is the authority.** Syntax and semantic checks are done by the
  database itself (prepare, not execute), not by a parser of our own that could
  disagree with it.

## Features

- **Editor:** the system Neovim with the user's config, fonts, mouse, IME and
  clipboard. Closing the app saves modified files first; nothing is discarded silently.
- **Application log:** the status bar counts warnings and errors since this
  instance last opened the log. Open it read-only in Neovim from the counts
  or with `:QuerymoonLog`, including after a desktop launch. Neovim highlights
  local times and severity levels. A failed button action leaves focus on the
  button and announces the error.
- **Connections and tree:** connections edited in a dialog or as TOML, with
  passwords in the OS keychain, an environment variable, asked for or printed by
  a command approved until quit (short-lived tokens). The tree
  browses database objects and SQL files with fuzzy search, manages those files,
  and shows, copies or saves an object's DDL. A default schema (PostgreSQL) or
  database (MySQL) is chosen per connection; PostgreSQL connections can switch databases.
- **Running SQL:** run a statement, selection or file, with several result tabs,
  run state in the sign column and cancellation. `UPDATE` and `DELETE` without
  `WHERE` ask first, or are allowed or refused per connection. Query history per connection,
  execution plans, and transactions with an auto-commit toggle, commit and rollback.
- **SQL intelligence:** diagnostics checked by the database, schema-aware
  completion, hover, go to definition and whitespace-only formatting.
- **Results:** a paged, virtualized grid with sorting, Vim-like navigation, row
  details, cell editing for single-table results with a key, copy and full export.
  Sorting replaces the grid with a new result that pages independently.
  A Messages tab keeps the latest 500 messages per run, including progress
  notices during PostgreSQL execution and output before errors or cancellation.
- **Pane focus:** configurable shortcuts move between the connection tree, editor
  and results, and back to the previous pane.
- **Theme:** colors follow the Neovim colorscheme, with overrides in `config.toml`.
  The text size outside the editor is configurable there too.
- **Settings:** a dialog edits the common settings in `config.toml`, opened from the
  editor header or with `:QuerymoonSettings`. The file can still be edited by hand.
- **Offline help:** `:help querymoon` opens the bundled manual.

The [offline manual](../crates/nvim/runtime/doc/querymoon.txt) covers commands,
defaults and shortcuts. These tests exercise representative user workflows.

| Workflow | Executable examples |
|---|---|
| Edit SQL with Neovim, save on close and render the editor | [Session](../crates/nvim/tests/session.rs), [saving](../crates/nvim/tests/save_on_close.rs), [canvas](../ui/src/editor/EditorCanvas.test.tsx) |
| Connect, browse objects and manage SQL files | [Connections](../ui/src/connections/ConnectionsPane.test.tsx), [tree](../ui/src/tree/ConnectionTree.test.tsx) |
| Run statements, inspect plans and manage transactions | [Execution](../crates/db/tests/execute_sqlite.rs), [plans](../ui/src/results/PlanView.test.tsx), [transaction guard](../ui/src/session/TransactionGuard.test.tsx) |
| Diagnose SQL, complete names and navigate to definitions | [LSP protocol](../crates/lsp/tests/protocol.rs) |
| Page, select, edit and export results | [Results pane](../ui/src/results/ResultsPane.test.tsx), [grid](../ui/src/results/grid.test.ts) |
| Follow Neovim colorscheme changes | [Theme](../ui/src/theme/useTheme.test.tsx) |

## Non-goals

- Windows (for now; tracked as an idea).
- Bundling Neovim: it is a system dependency.
- An in-app updater: updates come through the package manager.
- Filtering in the result grid: write a `WHERE` clause instead.

## Where to go next

- [Architecture](architecture.md): how the pieces fit together.
- [Decision records](decisions/README.md): why things are the way they are.
- Planned work and ideas: [GitHub issues](https://github.com/bomgar/querymoon/issues).
