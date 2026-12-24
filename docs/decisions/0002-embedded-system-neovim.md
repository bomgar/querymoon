# 0002. Embed the user's system Neovim as the editor

- Status: Accepted
- Date: 2026-12-16

## Context

The target users live in Neovim. Imitating Vim in a text widget never matches
their config, plugins and muscle memory.

## Decision

- The editor is a real **`nvim --embed`** process, found on the system (config key
  `nvim` → `PATH` → well-known install locations, since GUI apps on macOS get a
  minimal `PATH`). It is **not bundled**. Minimum version **0.13**; a missing or
  too old Neovim is explained in the editor pane.
- The **user's normal config** loads. Before it runs, the app sets
  **`vim.g.querymoon = true`** (like `vim.g.vscode`) so configs can adapt.
- **Neovim owns files, buffers, windows and tabpages** (one instance, one grid).
  The app adds no file tabs of its own.
- A configured `nvim` path is used strictly: a wrong path is an error, not a
  silent fallback.
- Exit or crash keeps the app open and offers a restart.
- On startup the app plugin replaces start screens (snacks dashboard, alpha,
  dashboard-nvim, mini.starter) with an empty buffer: files are opened from the
  tree (added 2026-12-17).
- Neovim's `PATH` is the inherited one plus nvim's own directory and the
  well-known install locations (Homebrew, MacPorts, Nix, `~/.local/bin`,
  `~/.cargo/bin`, ...), de-duplicated, so plugins find user tools when the app is
  started from Finder (added 2026-12-17, #49).
- The app runtime also ships the offline manual and prebuilt Vim help tags
  so `:help querymoon` works immediately (added 2026-12-24, #229).

## Consequences

- Users must install Neovim themselves; distribution packages are often too old.
- Externalized UI elements (native popupmenu, cmdline, tabline, multigrid) are
  possible later (#18, #19, #20).
