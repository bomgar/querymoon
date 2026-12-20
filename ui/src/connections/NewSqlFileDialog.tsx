import { type FormEvent, useState } from "react";
import { describeError } from "../errorForwarding";
import { Modal } from "./Modal";

/** Asks for a file name and creates an empty SQL file for a connection. */
export function NewSqlFileDialog({
  connectionId,
  create,
  onClose,
  onCreated,
}: {
  connectionId: string;
  create: (id: string, name: string) => Promise<string>;
  onClose: () => void;
  /** Called with the new file's path. */
  onCreated: (path: string) => void;
}) {
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!name.trim()) {
      setError("enter a file name");
      return;
    }
    setBusy(true);
    setError(null);
    create(connectionId, name).then(onCreated, (err: unknown) => {
      setError(describeError(err));
      setBusy(false);
    });
  };
  return (
    <Modal title={`New SQL file in ${connectionId}`} onClose={onClose}>
      <form className="form" onSubmit={submit} noValidate>
        <label className="form-field">
          <span className="form-label">File name (.sql is added)</span>
          <input value={name} onChange={(e) => setName(e.target.value)} spellCheck={false} />
        </label>
        <p className="form-hint">
          Created in connections/{connectionId}/sql/ and opened in the editor.
        </p>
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
          <button type="submit" className="primary" disabled={busy}>
            Create
          </button>
        </div>
      </form>
    </Modal>
  );
}
