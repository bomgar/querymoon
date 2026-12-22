# 0003. Render Neovim's grid ourselves (grid model in Rust, canvas in the webview)

- Status: Accepted
- Date: 2026-12-16

## Context

Embedding Neovim means implementing a UI for its msgpack-RPC UI protocol. Rendering
speed and input fidelity in a webview are the main technical risks.

## Decision

- RPC via **nvim-rs** (maintained, used by Neovide), UI attached with
  **`ext_linegrid`** and RGB colors.
- The **grid model lives in Rust** (cells, highlight table, cursor, modes, scroll;
  testable). Changed rows are sent as full rows of highlight runs plus the cursor
  through a Tauri `Channel`; the frontend only draws them on a **canvas 2D**.
- Attaching sends a snapshot first; snapshot and sink installation happen under one
  lock, so frames may repeat (harmless) but are never lost.
- The cursor arrives resolved for the current mode; any style change redraws the
  whole grid; decorations use a highlight's `special` color, else the text color.
- Input through a **hidden textarea** (keys, IME composition, dead keys; it follows
  the cursor so IME candidates appear in place) and pointer events
  (`nvim_input_mouse`, wheel deltas accumulated into whole steps). AltGr counts as
  plain text; macOS Option types characters.
- Font from **`guifont`** (families, `:h<size>` in points × 4/3), `linespace`
  adds pixels per row. The webview does not fall back to system fonts for Nerd
  Font icons, so the backend scans installed fonts once (`fontdb` + `ttf-parser`)
  and appends icon-capable families after the text font.
- The frontend measures the pane and calls `nvim_ui_try_resize` when the cell
  count changes.
- 2026-12-17: keys, mouse and resize go through **one ordered queue per Neovim
  session**, drained by a single task (the Tauri commands only enqueue), so they
  reach Neovim in the order they were sent. No Neovim request is awaited while
  holding the session lock; opening a file from the tree runs the open scheduled
  in Neovim, so a prompt it raises (e.g. a swap file) is answered in the editor.
- 2026-12-20: Neovim may wait at a prompt while starting (e.g. "-- More --"
  from the user's config) and then answers no startup request. The session is
  kept as soon as the UI is attached, and while startup requests wait at a prompt
  the editor status is `prompt`: the grid is shown so the user answers it as in a
  terminal, instead of the app dismissing it (#126). Time at a prompt does not
  count against the 5 s startup timeout.
- Latest-value pattern for status: the backend keeps the value (command) and
  pushes changes (event); the frontend subscribes first, then fetches, and ignores
  a fetch older than an event.
- 2026-12-22: without `guifont` the editor uses the bundled JetBrains Mono; with
  it, the bundled font follows the `guifont` families and icon fallbacks (0037,
  #207).

## Consequences

- Rendering logic is unit-tested in Rust; integration tests use a real headless
  Neovim.
- Ligatures and wide characters have basic support only.
