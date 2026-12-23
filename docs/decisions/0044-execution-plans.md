# 0044. Capture execution plans on a separate session

- Status: Accepted
- Date: 2026-12-23

## Context

Analyze executes SQL. Starting a read-only transaction on the user's session could
end existing work, and reusing a result grid could truncate the plan or rerun it
during export. Issue #22 covers four engines with different plan formats.

## Decision

Use explicit LSP commands for one statement. Reuse run events, progress, signs,
diagnostics and cancellation. Keep typed EXPLAIN on the ordinary Run path.
Open a disposable session for either command, using an explicit read-only
transaction for Analyze. MySQL rejects estimated UPDATE plans inside such a
transaction, so estimates use the engine’s plain EXPLAIN prefix. Reject ambiguous input and modifying Analyze
requests before connecting. SQLite supports estimates only.

Capture full values. Rust retains the raw response and normalizes it into a
preorder list with parent indices, engine details and optional decimal strings.
The plan tab uses this snapshot for navigation and copying. It has no reference
for sorting, editing or exporting by re-execution.

## Consequences

The plan sees committed data and configured defaults. It misses temporary tables,
uncommitted changes and session-local overrides. Read-only transactions cannot
guarantee that external functions have no side effects. Analyze is for trusted SQL.

Row and time metrics are per invocation. MariaDB total time is divided by loops.
Highlighting estimates local work by subtracting direct child contributions,
including through unmeasured wrappers. Parallelism and partial instrumentation
can make this approximate. Engine costs stay separate from milliseconds.
