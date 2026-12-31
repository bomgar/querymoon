import { createContext, type ReactNode, useCallback, useContext, useRef, useState } from "react";
import type { SessionState, TransactionEnd } from "../backend";
import { Modal } from "../connections/Modal";
import { describeError } from "../errorForwarding";
import { noCommitHint } from "./ConnectionHeader";
import styles from "./TransactionGuard.module.css";
import { defaultSessionBackend, type SessionBackend } from "./useSessionState";

/**
 * Settles open transactions before something ends their sessions (disconnect,
 * save, delete, quit; switching the database later): asks to commit, roll back
 * or cancel. Resolves true when it may go ahead (nothing was open, or it was
 * committed / rolled back), false when the user cancelled.
 *
 * `action` completes "Before …", e.g. "disconnecting".
 */
export type TransactionGuard = (connectionIds: string[], action: string) => Promise<boolean>;

const proceed: TransactionGuard = () => Promise.resolve(true);

const GuardContext = createContext<TransactionGuard>(proceed);

/** The guard of the surrounding provider (without one: always go ahead). */
export function useTransactionGuard(): TransactionGuard {
  return useContext(GuardContext);
}

/** Asks what to do with open transactions. */
export function TransactionPrompt({
  sessions,
  action,
  onEnd,
  onCancel,
}: {
  sessions: SessionState[];
  action: string;
  /** Ends every transaction; rejects with what went wrong. */
  onEnd: (end: TransactionEnd) => Promise<void>;
  onCancel: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const noCommit = sessions.map(noCommitHint).find((hint) => hint !== undefined);
  const end = (how: TransactionEnd) => {
    setBusy(true);
    setError(null);
    onEnd(how).catch((err: unknown) => {
      setError(describeError(err));
      setBusy(false);
    });
  };
  const single = sessions.length === 1 ? sessions[0] : undefined;
  return (
    <Modal
      title={single ? `Open transaction on ${single.label}` : "Open transactions"}
      onClose={onCancel}
    >
      {single ? (
        <p>
          Before {action}, commit or roll back the{" "}
          {single.transaction === "active" ? "" : `${single.transaction} `}
          transaction on <strong>{single.label}</strong>.
        </p>
      ) : (
        <>
          <p>Before {action}, commit or roll back the transactions on:</p>
          <ul className={styles.list}>
            {sessions.map((s) => (
              <li key={s.connectionId}>
                <strong>{s.label}</strong>
                {s.transaction === "active" ? "" : ` (${s.transaction})`}
              </li>
            ))}
          </ul>
        </>
      )}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div className="modal-actions">
        <span className="modal-actions-spacer" />
        <button type="button" onClick={onCancel}>
          Cancel
        </button>
        <button type="button" disabled={busy} onClick={() => end("rollback")}>
          Rollback
        </button>
        <button
          type="button"
          disabled={busy || noCommit !== undefined}
          title={noCommit}
          onClick={() => end("commit")}
        >
          Commit
        </button>
      </div>
    </Modal>
  );
}

type Pending = {
  id: number;
  sessions: SessionState[];
  action: string;
  resolve: (proceed: boolean) => void;
};

/** Provides the transaction guard; shows its prompt when needed. */
export function TransactionGuardProvider({
  backend = defaultSessionBackend,
  children,
}: {
  backend?: SessionBackend;
  children: ReactNode;
}) {
  const [pending, setPending] = useState<Pending | null>(null);
  const nextId = useRef(0);
  const current = useRef<Pending | null>(null);
  // A newer question replaces an unanswered one (which then does not go ahead).
  const show = useCallback((next: Pending | null) => {
    current.current?.resolve(false);
    current.current = next;
    setPending(next);
  }, []);
  const guard = useCallback<TransactionGuard>(
    async (connectionIds, action) => {
      let states: SessionState[];
      try {
        states = await Promise.all(connectionIds.map((id) => backend.get(id)));
      } catch {
        return true; // Unknown: nothing the user could settle.
      }
      const sessions = states.filter((s) => s.transaction !== "idle");
      if (sessions.length === 0) {
        return true;
      }
      return new Promise<boolean>((resolve) =>
        show({ id: nextId.current++, sessions, action, resolve }),
      );
    },
    [backend, show],
  );
  const finish = (go: boolean) => {
    if (!pending || current.current !== pending) return;
    current.current = null;
    setPending(null);
    pending.resolve(go);
  };
  const endAll = async (end: TransactionEnd) => {
    for (const session of pending?.sessions ?? []) {
      if (current.current !== pending) return;
      await backend.end(session.connectionId, end);
    }
    finish(true);
  };
  return (
    <GuardContext.Provider value={guard}>
      {children}
      {pending && (
        <TransactionPrompt
          key={pending.id}
          sessions={pending.sessions}
          action={pending.action}
          onEnd={endAll}
          onCancel={() => finish(false)}
        />
      )}
    </GuardContext.Provider>
  );
}
