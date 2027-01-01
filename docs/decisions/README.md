# Decision records

Significant decisions about querymoon's product and architecture, one per file
(context, decision, consequences). See [0023](0023-github-issues-and-decision-records.md)
for how they are kept.

To add one: copy [template.md](template.md) to the next number, fill it in, and
add it to the list below in the same change as the code it describes. To change a
decision, add a new record and mark the old one `Superseded by NNNN`.

| # | Decision | Status |
|---|---|---|
| 0001 | [Tauri with a Rust core and a React frontend](0001-tauri-rust-react.md) | Accepted |
| 0002 | [Embed the user's system Neovim as the editor](0002-embedded-system-neovim.md) | Accepted |
| 0003 | [Render Neovim's grid ourselves (grid model in Rust, canvas in the webview)](0003-neovim-ui-rendering.md) | Accepted |
| 0004 | [All SQL features through an in-process language server](0004-in-process-language-server.md) | Accepted |
| 0005 | [Configuration and working directory](0005-config-and-working-directory.md) | Accepted |
| 0006 | [Connections as TOML files in the working directory](0006-connections-as-files.md) | Accepted |
| 0007 | [Secrets in the OS keychain or environment variables](0007-secrets.md) | Accepted |
| 0008 | [tokio-postgres and rusqlite instead of sqlx](0008-database-drivers.md) | Accepted |
| 0009 | [Separate metadata and execution connections](0009-separate-connections.md) | Accepted |
| 0010 | [Run SQL as LSP commands; keymaps in config.toml](0010-execution-through-lsp.md) | Accepted |
| 0011 | [Paged results with backpressure; cells as text](0011-paged-results.md) | Accepted |
| 0012 | [Autocommit, and cancellation repeated until the run stops](0012-autocommit-and-cancel.md) | Accepted |
| 0013 | [The database checks the SQL](0013-diagnostics-by-the-database.md) | Accepted |
| 0014 | [Tolerant SQL analysis of our own, behind a trait](0014-tolerant-sql-analysis.md) | Accepted |
| 0015 | [Schema catalog, completion, hover and definition](0015-schema-catalog-and-intelligence.md) | Accepted |
| 0016 | [Theme derived from Neovim highlight groups](0016-theme-from-neovim.md) | Accepted |
| 0017 | [Result grid interaction](0017-result-grid-interaction.md) | Accepted |
| 0018 | [Sorting re-runs the statement with ORDER BY](0018-sorting-by-rerun.md) | Accepted |
| 0019 | [Copy and export: one writer, streamed export by re-running](0019-copy-and-export.md) | Accepted |
| 0020 | [Default schema per PostgreSQL connection](0020-default-schema.md) | Accepted |
| 0021 | [Tests with a 70% coverage gate, against real engines](0021-quality-gates.md) | Accepted |
| 0022 | [Packaging and distribution](0022-packaging-and-distribution.md) | Accepted |
| 0023 | [Plan in GitHub issues, decisions as records](0023-github-issues-and-decision-records.md) | Accepted |
| 0024 | [Save modified buffers when closing](0024-save-on-close.md) | Accepted |
| 0025 | [The webview refers to statements; a strict content security policy](0025-backend-held-statements-and-csp.md) | Accepted |
| 0026 | [Welcome page and unbound buffers](0026-welcome-page.md) | Accepted |
| 0027 | [Transaction management: auto-commit per session, state from the database](0027-transaction-management.md) | Accepted |
| 0028 | [A password that is asked for and kept until restart](0028-password-prompt.md) | Accepted |
| 0029 | [Browsing other databases of a PostgreSQL server: a switch for the session](0029-switch-database.md) | Accepted |
| 0030 | [MySQL and MariaDB: one driver, databases as the schema level](0030-mysql-and-mariadb.md) | Accepted |
| 0031 | [Smooth cursor animation on a 2D overlay canvas](0031-cursor-animation.md) | Accepted |
| 0032 | [Editing result cells: value-based edits, reviewed in Neovim](0032-inline-data-editing.md) | Accepted |
| 0033 | [Run state of statements in the sign column](0033-run-state-signs.md) | Accepted |
| 0034 | [Renaming, duplicating and deleting SQL files from the tree](0034-sql-file-actions.md) | Accepted |
| 0035 | [TypeScript types generated from the Rust types (ts-rs, not committed)](0035-typescript-types-from-rust.md) | Accepted |
| 0036 | [The tree's expanded and selected nodes, remembered per working directory](0036-remembered-tree-state.md) | Accepted |
| 0037 | [Bundled JetBrains Mono; the result grid uses the editor's font](0037-bundled-editor-font.md) | Accepted |
| 0038 | [SQL formatting: whitespace only, line breaks by syntax](0038-sql-formatting.md) | Accepted |
| 0039 | [OS shortcuts in the tree: SQL files on the system clipboard](0039-tree-clipboard-shortcuts.md) | Accepted |
| 0040 | [The DDL of tree objects: shown in Neovim, copied, saved or appended](0040-ddl-from-the-tree.md) | Accepted |
| 0041 | [TanStack Virtual for the connection tree and result grid](0041-virtual-rows.md) | Accepted |
| 0042 | [Radix Dialog for modal prompts](0042-radix-dialog.md) | Accepted |
| 0043 | [Radix Menu for tree and grid context menus](0043-context-menus.md) | Accepted |
| 0044 | [Capture execution plans on a separate session](0044-execution-plans.md) | Accepted |
| 0045 | [CSS Modules for component styles](0045-css-modules.md) | Accepted |
| 0046 | [Local shortcuts and help in the tree and results](0046-panel-shortcuts.md) | Accepted |
| 0047 | [Per-connection SQL history in SQLite](0047-query-history.md) | Accepted |
| 0048 | [Tabler icons for the app UI](0048-tabler-icons.md) | Accepted |
| 0049 | [Test databases started by the tests (Testcontainers)](0049-testcontainers.md) | Accepted |
| 0050 | [Keyboard focus across application panes](0050-pane-navigation.md) | Accepted |
| 0051 | [Passwords from a command, renewed when the server rejects them](0051-password-command.md) | Accepted |
| 0052 | [A daily application log in XDG state](0052-app-log.md) | Accepted |
| 0053 | [Spacing tokens of our own](0053-spacing-tokens.md) | Accepted |
| 0054 | [A settings dialog that edits config.toml](0054-settings-dialog.md) | Accepted |
| 0055 | [One id and one owner per step for reviewing edited cells](0055-edit-review-lifecycle.md) | Accepted |
| 0056 | [Ask in Neovim before running UPDATE or DELETE without WHERE](0056-writes-without-where.md) | Accepted |
