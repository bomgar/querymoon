import { type FormEvent, useId, useRef, useState } from "react";
import { describeError } from "../errorForwarding";
import { errorProps, Field } from "./Field";
import { Modal } from "./Modal";

/** The part of a file name before `.sql` (case ignored). */
export function stem(name: string): string {
  return name.replace(/\.sql$/i, "");
}

/**
 * Asks for a SQL file name (new, renamed or duplicated file) and submits it;
 * the backend validates it. A prefilled name has its stem selected.
 */
export function SqlFileNameDialog({
  title,
  hint,
  initial = "",
  action,
  submit,
  onClose,
  onDone,
}: {
  title: string;
  hint: string;
  initial?: string;
  /** Label of the submit button. */
  action: string;
  /** Resolves to the resulting file's path. */
  submit: (name: string) => Promise<string>;
  onClose: () => void;
  onDone: (path: string) => void;
}) {
  const [name, setName] = useState(initial);
  const [attempted, setAttempted] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const errorId = useId();
  const nameError =
    attempted && !name.trim() ? { id: errorId, message: "enter a file name" } : undefined;
  const input = useRef<HTMLInputElement>(null);
  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    setAttempted(true);
    if (!name.trim()) {
      return;
    }
    setBusy(true);
    setError(null);
    submit(name).then(onDone, (err: unknown) => {
      setError(describeError(err));
      setBusy(false);
    });
  };
  return (
    <Modal
      title={title}
      onClose={onClose}
      onOpenAutoFocus={(event) => {
        // Keep the extension outside the selection when replacing a file name.
        event.preventDefault();
        input.current?.focus();
        input.current?.setSelectionRange(0, stem(initial).length);
      }}
    >
      <form className="form" onSubmit={onSubmit} noValidate>
        <Field label="File name (.sql is added)" error={nameError}>
          <input
            ref={input}
            value={name}
            onChange={(e) => setName(e.target.value)}
            spellCheck={false}
            {...errorProps(nameError)}
          />
        </Field>
        <p className="form-hint">{hint}</p>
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
            {action}
          </button>
        </div>
      </form>
    </Modal>
  );
}
