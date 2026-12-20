import { useEffect, useState } from "react";
import { describeError } from "../errorForwarding";
import { Modal } from "./Modal";

/**
 * Asks before deleting a SQL file permanently; says so if the file has unsaved
 * changes in the editor, which are discarded with it.
 */
export function ConfirmDeleteSqlFile({
  connectionId,
  name,
  isModified,
  remove,
  onClose,
  onDeleted,
}: {
  connectionId: string;
  name: string;
  isModified: (id: string, name: string) => Promise<boolean>;
  remove: (id: string, name: string) => Promise<void>;
  onClose: () => void;
  onDeleted: () => void;
}) {
  const [modified, setModified] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    // Unknown (e.g. no editor) reads as unmodified: the question stands anyway.
    isModified(connectionId, name).then(
      (yes) => current && setModified(yes),
      () => undefined,
    );
    return () => {
      current = false;
    };
  }, [isModified, connectionId, name]);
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
      {modified && (
        <p className="form-error">
          {name} has unsaved changes in the editor. They are discarded too.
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
        <button type="button" className="danger" onClick={confirm} disabled={busy}>
          Delete
        </button>
      </div>
    </Modal>
  );
}
