# 0010. Run SQL as LSP commands; keymaps in config.toml

- Status: Accepted
- Date: 2026-12-16

## Context

Running SQL is an editor interaction and should go through the language server
(ADR 0004).

## Decision

- `workspace/executeCommand` **`querymoon.run`** with `{uri, mode, range}` (modes:
  statement under cursor, selection, file) and `querymoon.cancel`; also offered as
  **code actions**. Progress via `$/progress`.
- Statements are split dialect-aware (quotes, comments, PostgreSQL dollar quoting,
  SQLite trigger bodies, `BEGIN ATOMIC`).
- The plugin defines `:QuerymoonRun…` commands, `<Plug>` mappings and
  **buffer-local keymaps configured in `config.toml` `[keymaps]`** (empty string
  disables one). Defaults: `<C-CR>` statement/selection, `<C-S-CR>` file,
  `<C-F2>` cancel (`<C-c>` is Neovim's interrupt key; the GUI tells `<C-S-…>` and
  `<C-CR>` apart, unlike most terminals).
- **Results belong to a buffer:** switching buffers switches the panel to that
  buffer's last results. The panel follows the running statement, jumps to a
  failure, and shows the last result when a run completes.
- Errors are shown in the panel **and** as a diagnostic on the failed statement.

## Consequences

- Users can remap everything in their Neovim config through the `<Plug>` mappings.

2026-12-29 (#272). A run shares one Messages tab across its statements.
The first message selects it if no statement has returned a result yet.
Rows take precedence over an automatically opened tab. Selecting Messages
explicitly keeps it visible. A failure still selects the failing statement.
To bound rendering and storage on noisy scripts, the tab keeps the last
500 messages per run and shows how many it omitted.
The run ID travels with the message so late output during paging stays with the original buffer.
PostgreSQL notices come from the execution connection's socket task.
