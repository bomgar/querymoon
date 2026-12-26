import { useRef } from "react";
import { useDialogForm } from "./dialogForm";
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
  const dialog = useDialogForm({
    defaultValues: { name: initial },
    validate: ({ name }) => (name.trim() ? {} : { name: "enter a file name" }),
    onSubmit: async ({ name }) => onDone(await submit(name)),
  });
  const { form, error } = dialog;
  const input = useRef<HTMLInputElement>(null);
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
      <form
        className="form"
        onSubmit={(event) => {
          event.preventDefault();
          dialog.submit();
        }}
        noValidate
      >
        <form.AppField name="name">
          {(field) => (
            <field.TextField ref={input} label="File name (.sql is added)" spellCheck={false} />
          )}
        </form.AppField>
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
          {/* Stays locked once submitted: the caller closes the dialog. */}
          <button
            type="submit"
            className="primary"
            disabled={dialog.submitting || dialog.submitted}
          >
            {action}
          </button>
        </div>
      </form>
    </Modal>
  );
}
