import { useEffect, useState } from "react";
import { describeError } from "../errorForwarding";
import { Modal } from "./Modal";

/** How long the editor may take to say whether the file has unsaved changes. */
export const MODIFIED_CHECK_MS = 3000;

type Check = "checking" | "modified" | "clean" | "unknown";

/**
 * Asks before deleting a SQL file permanently; says so if the file has unsaved
 * changes in the editor, which are discarded with it. Delete waits for that
 * check (at most `checkTimeoutMs`), so the warning cannot be missed.
 */
export function ConfirmDeleteSqlFile({
  connectionId,
  name,
  isModified,
  remove,
  onClose,
  onDeleted,
  checkTimeoutMs = MODIFIED_CHECK_MS,
}: {
  connectionId: string;
  name: string;
  isModified: (id: string, name: string) => Promise<boolean>;
  remove: (id: string, name: string) => Promise<void>;
  onClose: () => void;
  onDeleted: () => void;
  checkTimeoutMs?: number;
}) {
  const [check, setCheck] = useState<Check>("checking");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    const settle = (result: Check) => {
      if (current) {
        current = false;
        setCheck(result);
      }
    };
    const timer = setTimeout(() => settle("unknown"), checkTimeoutMs);
    isModified(connectionId, name).then(
      (yes) => settle(yes ? "modified" : "clean"),
      () => settle("unknown"),
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [isModified, connectionId, name, checkTimeoutMs]);
  const confirm = () => {
    setBusy(true);
    remove(connectionId, name).then(onDeleted, (err: unknown) => {
      setError(describeError(err));
      setBusy(false);
    });
  };
  return (
    <Modal title={`Delete ${name}?`} onClose={onClose}>
      <p>
        This deletes{" "}
        <code>
          connections/{connectionId}/sql/{name}
        </code>{" "}
        permanently. It cannot be undone.
      </p>
      {check === "modified" && (
        <p className="form-error">
          {name} has unsaved changes in the editor. They are discarded too.
        </p>
      )}
      {check === "unknown" && (
        <p className="form-error">
          The editor did not say whether {name} has unsaved changes. Any are discarded too.
        </p>
      )}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div className="modal-actions">
        <span className="modal-actions-spacer" />
        <button type="button" onClick={onClose}>
          Cancel
        </button>
        <button
          type="button"
          className="danger"
          onClick={confirm}
          disabled={busy || check === "checking"}
        >
          Delete
        </button>
      </div>
    </Modal>
  );
}
