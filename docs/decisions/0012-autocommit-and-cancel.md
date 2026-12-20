# 0012. Autocommit, and cancellation repeated until the run stops

- Status: Accepted
- Date: 2026-12-16

## Context

A query tool needs predictable transaction behaviour and reliable cancellation.

## Decision

- **Autocommit:** every statement commits on its own; explicit `BEGIN`/`COMMIT`
  works because the buffer's connection keeps its session.
- **Cancel is repeated until the run stops**, and the execution connection is
  opened before a run starts: a cancel landing before the connection existed, or
  between two statements, used to be lost (found by a flaky CI test).
- Cancel is available from a keymap, the command, and the result toolbar.

## Consequences

- No transaction UI yet (#16).

2026-12-17 (#42): a data-modifying statement with a result (`... RETURNING`) runs
to completion before it returns, so autocommit commits it at once and no locks
stay held by an open result; rows beyond 10 000 are dropped and counted (ADR 0011).

2026-12-18 (#16): auto-commit can be switched off per session, the transaction
state shows above the editor, and Commit/Rollback are offered (ADR 0027).

2026-12-20 (#123): a connection counts as busy from before its session connects
(also while a password prompt is open), so a second run, a fetch or a commit is
refused rather than queued. A cancel during the connect stops the run before its
first statement. A pending password prompt stays open: other waiters (the tree)
may share it and the user may still want to connect; once it is answered, the
cancelled run ends without sending anything.
