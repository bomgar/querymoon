# 0005. Configuration and working directory

- Status: Accepted
- Date: 2026-12-16

## Context

The app needs settings (Neovim path, keymaps, result options, theme) and a place for
connections and SQL files that users can edit and version.

## Decision

- Paths follow **XDG on Linux and macOS** (like Neovim): config in
  `$XDG_CONFIG_HOME/querymoon/config.toml`, data in `$XDG_DATA_HOME/querymoon`,
  state in `$XDG_STATE_HOME/querymoon`.
- The config is **read once at startup** (restart to apply). Missing → defaults;
  invalid → defaults and a visible problem in the UI (also logged). **Unknown keys
  are rejected** so typos surface; invalid sections (e.g. `[theme]`) invalidate the
  whole file the same way.
- One **working directory** (`working_dir`, absolute or `~/...`, default
  `$XDG_DATA_HOME/querymoon`) holds all connections and SQL files.
  `QUERYMOON_WORKING_DIR` overrides it for one run (development, demos, tests); no
  CLI flag.
- App settings live in `config.toml` (`[keymaps]`, `[results]`, `[theme]`), one
  place for everything.
- **The app never writes `config.toml`** (changed by the note below). Settings remembered from the UI (copy
  format, header row) go to `$XDG_STATE_HOME/querymoon/state.toml`, with defaults
  from `config.toml`.

## Consequences

- Users edit `config.toml` by hand; there is no settings UI (see the note below).
- Tauri's webview data lives separately in `$XDG_DATA_HOME/dev.querymoon.app`.

**2026-12-31:** [0054](0054-settings-dialog.md) adds a settings dialog that writes
`config.toml`. The rest of this record still applies.
