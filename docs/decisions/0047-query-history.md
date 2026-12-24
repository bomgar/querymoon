# 0047. Per-connection SQL history in SQLite

- Status: Accepted
- Date: 2026-12-24

## Context

Users want to retrieve SQL after editing a file or restarting the app. Working
directories can be shared through version control. SQL can contain secrets.

## Decision

Store history in a private SQLite file under XDG state, keyed by canonical
working directory and connection ID. Record the original source and execution
metadata when each user statement finishes. Keep the executable text and its
diagnostic offsets separate from the source with comments and delimiters.
Record the duration through the first page and omit the row count when more
pages remain. Never store result cells or database error messages.

Prune in the insert transaction, keeping 10,000 executions per scope by default.
Run storage on a blocking worker with a short lock timeout. Failures are logged
and leave the query outcome unchanged.

Resolve the requesting document through LSP. Return either every execution or
the latest per exact SQL text with its retained count. Neovim uses the enabled
Snacks picker directly for SQL previews until it supports `preview_item` (#243).
Otherwise it calls `vim.ui.select`. The choice is inserted as one buffer edit.
Clearing needs confirmation and uses the same scope as listing.

## Consequences

The default picker works without plugins. Search and previews depend on the
user's picker. History is plaintext and can be disabled. Renaming a working
directory or connection changes which history is visible.
