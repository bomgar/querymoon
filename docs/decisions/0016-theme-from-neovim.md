# 0016. Theme derived from Neovim highlight groups

- Status: Accepted
- Date: 2026-12-16

## Context

The app should look consistent with the editor without maintaining two themes.

## Decision

- The plugin reads **highlight groups** (`Normal`, `NormalFloat`, `Comment`,
  `WinSeparator`, `Title`, `Visual`, `CursorLine`, `Pmenu`, `PmenuSel`,
  `DiagnosticError`, `DiagnosticWarn`, `'background'`) on attach and on every
  `:colorscheme` / `'background'` change and sends them to the app.
- Mapping: text/surface from `Normal`; background from `NormalFloat` (or a mix
  towards the text color); muted from `Comment`; borders from `WinSeparator`;
  accent from `Title`; selection from `Visual`/`CursorLine`; menus from
  `Pmenu`/`PmenuSel`; error/warning from diagnostics. Missing colors are mixed
  from foreground/background.
- **Overrides in `config.toml` `[theme]`** (partial). Tokens become CSS variables
  (`--color-*`), applied live.
- **No font changes** outside the editor: panels keep the system UI font, the
  result grid uses monospace.
- Before Neovim reports, the OS light/dark preference applies.

- 2026-12-20: `Search` is read too; it colors search matches in the tree
  (`search_bg` / `search_fg`, #161). The current match (the selected row) uses
  `CurSearch`, or `IncSearch` in older schemes (`search_current_bg` / `_fg`).
- 2026-12-22: monospace text outside the editor (result grid, row detail, result
  errors) now uses the editor's font list (0037, #207); panels keep the system UI
  font.

## Consequences

- Colorschemes with very subtle `WinSeparator` colors give faint borders (revisit: #6).
