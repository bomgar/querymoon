# 0033. Run state of statements in the sign column

- Status: Accepted
- Date: 2026-12-19

## Context

A run of several statements only showed its progress in the result panel and as
LSP work-done progress (statusline). Other tools (DataGrip's gutter, Neovim's
neotest plugin) show each statement's state next to it in the editor, which is
where the user looks (issue #133). Per the product principles, editor
interactions go through the language server.

## Decision

- The language server sends a custom notification, `querymoon/runState`, for
  each change in a run: the document's URI, a run id (increasing across runs)
  and every statement of the run in order with its range (in the negotiated
  position encoding; `null` if it was edited before the run started) and state:
  `queued`, `running`, `ok`, `failed`, `skipped` (cancelled or not reached).
  The full list is sent each time, so a late or lost message does no harm.
- States follow from the executor's existing progress (statement *n* started:
  earlier ones are done) and the run's outcome, which wins over progress. The
  `Executor` interface is unchanged.
- The first notification is sent when the first statement starts, i.e. once the
  run is accepted. A run rejected before that (connection busy, cannot connect)
  sends none, so the signs of a run still going on in that buffer stay. While a
  run connects or waits for a password, no signs show yet.
- The plugin (`querymoon/signs.lua`) shows the latest run of a buffer as
  extmarks with `sign_text` in its own namespace, one on each statement's first
  line; older runs' notifications are ignored. A new run of the buffer replaces
  all its signs, also for a partial run. Signs stay after the run until then.
- Editing a statement removes its sign: each mark spans its statement (typed
  text at the end belongs to it) and remembers its text and the character
  before it; an edit that changes either drops the mark. Lines added above
  only move it.
- The running sign is a spinner (a timer in the plugin, only while something
  runs).
- Glyphs: Nerd Font icons when the app found an installed Nerd Font (the same
  detection as the editor's icon fallbacks; passed to the plugin when it
  attaches), plain Unicode otherwise. Users override them per state, or turn
  signs off, with `require("querymoon").setup({ signs = ... })`. Highlight
  groups `QuerymoonSign{Queued,Running,Ok,Failed,Skipped}` are defined with
  `default = true`, linked to `Comment` and `DiagnosticSign*`.
- `signcolumn=no` is respected: the plugin does not change the option.
- 2026-12-19: after each change of a buffer's signs the plugin draws its
  'statuscolumn' again 75 ms later (a pending refresh is not postponed; changes
  while it is pending get one more after it). A
  statuscolumn that caches signs (snacks.nvim's, for 50 ms) otherwise answers
  Neovim's immediate redraw from signs cached just before the change, e.g. by
  the redraw for the diagnostics a run publishes when it starts, and stale
  signs stay (issue #137).

Rejected: placing signs from the app's query events (would bypass the language
server and need positions it does not have); `$/progress` alone (carries no
positions per statement); the legacy `:sign` API (extmarks move with edits).

## Consequences

- Users see the state of every statement where it is, including after the run.
- A second custom notification next to `querymoon/bufferInfo`; other LSP
  clients ignore it.
- Signs compete with other signs on the same line (priority 20 by default,
  above diagnostics' 10; configurable).
