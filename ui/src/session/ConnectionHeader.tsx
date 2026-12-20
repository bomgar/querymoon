import { useCallback, useState } from "react";
import type { SessionState, TransactionEnd } from "../backend";
import { describeError } from "../errorForwarding";
import { defaultSessionBackend, type SessionBackend, useSessionState } from "./useSessionState";

/** Why a failed transaction offers no commit. */
export const FAILED_HINT = "The transaction failed: roll it back (nothing can be committed)";

/** Why a lost transaction offers no commit. */
export const LOST_HINT =
  "The connection to the server was lost and the server rolled back the transaction: roll it back to continue";

/** Why a transaction that is not open offers no commit, if it is failed or lost. */
export function noCommitHint(state: SessionState): string | undefined {
  switch (state.transaction) {
    case "failed":
      return FAILED_HINT;
    case "lost":
      return LOST_HINT;
    default:
      return undefined;
  }
}

function TransactionBadge({ state }: { state: SessionState }) {
  switch (state.transaction) {
    case "active":
      return (
        <span className="connection-header-badge" role="status">
          Transaction open
        </span>
      );
    case "failed":
      return (
        <span className="connection-header-badge failed" role="status" title={FAILED_HINT}>
          Transaction failed
        </span>
      );
    case "lost":
      return (
        <span className="connection-header-badge failed" role="status" title={LOST_HINT}>
          Transaction lost
        </span>
      );
    case "idle":
      return null;
  }
}

type ConnectionHeaderProps = {
  connectionId: string | null;
  backend?: SessionBackend;
};

/** An action on a connection's session: still running, or why it failed. */
type Activity = { busy: boolean; error: string | null };

const IDLE: Activity = { busy: false, error: null };

/**
 * The strip above the editor (as in JetBrains IDEs): the current buffer's
 * connection with its session controls. Always shown at the same height, also
 * for buffers without a connection, so switching buffers (a picker, another
 * file) never resizes the editor.
 *
 * A running action and its error belong to their connection: another
 * connection's strip is not affected, and switching back shows them again.
 */
export function ConnectionHeader({ connectionId, backend }: ConnectionHeaderProps) {
  const [activities, setActivities] = useState<Record<string, Activity>>({});
  const update = useCallback(
    (id: string, activity: Activity) => setActivities((all) => ({ ...all, [id]: activity })),
    [],
  );
  return (
    <ConnectionStrip
      // Fresh per connection: no session state of another one is ever shown.
      key={connectionId ?? ""}
      connectionId={connectionId}
      backend={backend}
      activity={(connectionId && activities[connectionId]) || IDLE}
      onActivity={update}
    />
  );
}

function ConnectionStrip({
  connectionId,
  backend = defaultSessionBackend,
  activity,
  onActivity,
}: ConnectionHeaderProps & {
  activity: Activity;
  onActivity: (connectionId: string, activity: Activity) => void;
}) {
  const [state, apply] = useSessionState(connectionId, backend);
  const { busy, error } = activity;
  if (!connectionId) {
    return <div className="connection-header connection-header--none">No connection</div>;
  }
  if (!state) {
    // Its state is loading (or could not be read): an empty strip of the same height.
    return <div className="connection-header connection-header--loading" />;
  }
  const id = state.connectionId;
  const act = (action: () => Promise<SessionState>) => {
    onActivity(id, { busy: true, error: null });
    action().then(
      (next) => {
        apply(next);
        onActivity(id, IDLE);
      },
      (err: unknown) => onActivity(id, { busy: false, error: describeError(err) }),
    );
  };
  const end = (how: TransactionEnd) => act(() => backend.end(state.connectionId, how));
  const idle = state.transaction === "idle";
  return (
    <div className="connection-header" role="toolbar" aria-label="Connection">
      <span className="connection-header-name" title={`Connection ${state.connectionId}`}>
        {state.label}
      </span>
      {state.database !== null && (
        <span className="connection-header-database" title="Database (switch it in the tree)">
          {state.database}
        </span>
      )}
      <span className="result-toolbar-separator" />
      <label
        title={
          state.autoCommit
            ? "Every statement commits on its own"
            : "A run opens a transaction; it stays open until Commit or Rollback"
        }
      >
        <input
          type="checkbox"
          checked={state.autoCommit}
          disabled={busy}
          onChange={(e) => act(() => backend.setAutoCommit(state.connectionId, e.target.checked))}
        />{" "}
        Auto-commit
      </label>
      <TransactionBadge state={state} />
      <button
        type="button"
        className="result-toolbar-button"
        disabled={busy || state.transaction !== "active"}
        title={noCommitHint(state) ?? "Commit the open transaction"}
        onClick={() => end("commit")}
      >
        Commit
      </button>
      <button
        type="button"
        className="result-toolbar-button"
        disabled={busy || idle}
        title="Roll back the open transaction"
        onClick={() => end("rollback")}
      >
        Rollback
      </button>
      {error && (
        <span className="connection-header-error" role="alert" title={error}>
          {error}
        </span>
      )}
    </div>
  );
}
