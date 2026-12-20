# 0004. All SQL features through an in-process language server

- Status: Accepted
- Date: 2026-12-16

## Context

SQL features (run, diagnostics, completion, hover) should work with the user's
Neovim setup: their completion plugin, diagnostic config and keymaps.

## Decision

- An **in-process language server** (`querymoon-lsp`, **tower-lsp-server**) shares
  state with the database layer and the UI.
- **Transport:** a Unix socket in a private per-process runtime directory
  (`$XDG_RUNTIME_DIR/querymoon-<random>/`, else the temp dir; mode 0700); Neovim
  connects with `vim.lsp.rpc.connect`. Paths reach Neovim through environment
  variables (`QUERYMOON_LSP_SOCKET`, `QUERYMOON_RUNTIME`), never spliced into
  commands.
- **Lua runtime embedded in the binary** (`include_str!`), written to the runtime
  directory at startup (no dev/release resource path differences). `--cmd`
  prepends it to `runtimepath`; after startup the app calls
  `require("querymoon")._attach(...)` over RPC, which also survives plugin managers
  resetting `runtimepath`. `:checkhealth querymoon` reports the state.
- The server attaches to **every buffer with filetype `sql`**. A buffer's
  connection follows from its location (`connections/<id>/sql/`); files elsewhere
  get the server without a connection. The plugin sets `b:querymoon_connection`.
- **Active buffer → app** via `rpcnotify` on the UI channel (works for every
  buffer, not only LSP-attached ones).
- Other SQL language servers may attach to the same buffers; nothing is disabled.
- Opening files from the tree: the backend accepts only paths inside the working
  directory and passes the path as an argument; the open command is `:drop` by
  default and configurable (`require("querymoon").setup({ open = ... })`).
- Position encoding is negotiated (UTF-8/16/32).
- 2026-12-17: The runtime directory is created like `mkdtemp` (unpredictable
  name, exclusive create, mode 0700, owner and mode verified), since it may sit in
  a shared `/tmp`; stale cleanup only removes our own directories. If the socket
  path would exceed the `sun_path` limit (104 bytes on macOS), `/tmp` is used
  instead (#50).
- 2026-12-20: Liveness of a runtime directory is an exclusive `flock` on
  `<dir>/lock`, held by the owning instance for its lifetime and released by the
  kernel when it ends; the lock file is created under another name, locked, then
  renamed, so it never appears unlocked. Cleanup removes a directory only when its
  lock can be taken (not, as before, when no socket listens: that removed the
  directory of an instance still starting up or whose bind failed). A directory
  without a lock file (mid-creation, a failed start, an older version) is removed
  only after a minute unchanged and with no listening socket (#129).

## Consequences

- Editor interactions never bypass LSP; custom needs use LSP extensions
  (`querymoon/bufferInfo`, `workspace/executeCommand`).
- Grid actions that are not editor interactions (sorting, export) are app
  commands, not language-server runs (see ADR 0018, 0019).
