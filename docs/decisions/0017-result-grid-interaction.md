# 0017. Result grid interaction

- Status: Accepted
- Date: 2026-12-16

## Context

The result panel should be usable without the mouse and fit a Vim user's habits,
without competing with Neovim for keys.

## Decision

- **Vim-like keys only inside the grid** (when it has focus): `h j k l`/arrows,
  `0 $`, `gg G`, `Ctrl-d Ctrl-u`, `Enter`/`o` for the row detail, `y`/`Ctrl+C` to
  copy. No jumping into the grid from Neovim.
- **Selection:** a cell (click), rows (row number; Shift/Ctrl-click), columns
  (Ctrl-click a header; Shift extends). A plain header click sorts.
- Columns are resizable (including row numbers) and reorderable by dragging
  (display only).
- Row detail view with indented JSON.
- **No native text selection in the grid**: it has its own selection and copy
  (added 2026-12-17, Shift-click highlighted text otherwise).
- **No filter:** write a `WHERE` clause.

## Consequences

- Text inside a cell can only be copied as a whole cell value.

2026-12-23 (#226): Drag between data cells or click one corner and
Shift-click the other. Further Shift-clicks keep the first corner fixed.
The grid highlights the range and reports its dimensions. The selection
survives scrolling, even when its rows leave the DOM.
