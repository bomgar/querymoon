# 0055. One id and one owner per step for reviewing edited cells

- Status: Accepted
- Date: 2026-12-31

## Context

Saving edited cells (ADR 0032) passes through the webview, Rust and Neovim. Each
kept its own idea of the review: a `previewing` flag in the panel, one pending
entry in Rust, one window in Neovim. Only Rust and Neovim knew the review's id;
events and Cancel named the result instead. An answer to an old review could
therefore end a newer one of the same result, Cancel while the statements were
still being written left a preview for discarded changes, and closing a preview
could close the next one. A reload that failed after saving looked like any
failed sort (#247).

## Decision

- **One id per review**, given out by Rust and growing. Requests, LSP commands
  and `Edits*` events name it; an id that is not the current one does nothing.
- **Preparing and showing are two commands.** `result_prepare_edits` returns the
  id, then `result_show_edits` opens the preview. The panel so knows the id before
  anything can happen to the review, and drops it unseen if the user cancelled
  meanwhile. Rejected: one command returning the id (events could overtake its
  answer), ids made by the webview (they start over when it reloads).
- **Each side owns one thing.** The panel owns the changed values and the phase
  the grid shows (`EditPhase` in `ui/src/results/model.ts`). Rust owns the
  statements: a review is taken out of the waiting slot once, to apply, abort or
  replace it. Neovim owns the window, and answers for its id once.

  | Phase of the grid | Left by |
  |---|---|
  | `editing` | Save → `preparing` |
  | `preparing` | id returned → `reviewing`; refused, Cancel → `editing` |
  | `reviewing` | `EditsApplying` → `applying`; `EditsAborted` (closed, replaced, Neovim ended), not shown, Cancel → `editing` |
  | `applying` | `EditsApplied` → `refreshing`; `EditsFailed` → `editing` |
  | `refreshing` | rows loaded again, or that failed → `editing` |

  Only Cancel and `EditsApplied` drop the changes.
- 2026-12-31: If the LSP request cannot be sent, is rejected or loses its
  client before a reply, Neovim sends `edit_preview_closed` with the review id
  on the app channel (#290). This ends a matching waiting review with
  `EditsAborted`. Applying still requires LSP.
- **Applying is a step of its own** (`EditsApplying`): Cancel is off, since it
  could no longer keep the changes from being saved.
- **A failed reload says the changes are saved** and that the rows show the
  values from before. The changes are not offered again. In an open transaction
  (`EditsApplied` with `committed: false`) it says that they are not committed
  instead: on PostgreSQL the failed query fails the transaction and they are lost.
- **A save is always reported**, also when Cancel came too late to stop it.
- **No editing while rows are loaded again** (after saving or for a sort): changes
  are kept by row position and would land in another row.

## Consequences

- Saving takes one more round trip between webview and backend.
- After a failed reload the grid shows outdated values. Editing a cell
  whose stored value differs ends in a conflict, so nothing is overwritten.
