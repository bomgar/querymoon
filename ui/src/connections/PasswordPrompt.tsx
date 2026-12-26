import { useStore } from "@tanstack/react-form";
import { useEffect, useState } from "react";
import {
  answerPassword,
  onPasswordRequest,
  type PasswordAnswer,
  type PasswordRequest,
  pendingPasswordRequests,
} from "../backend";
import { describeError } from "../errorForwarding";
import { useDialogForm } from "./dialogForm";
import { Modal } from "./Modal";

/** Where password requests come from and go to (the backend; a fake in tests). */
export type PromptSource = {
  subscribe: (handler: (request: PasswordRequest) => void) => Promise<() => void>;
  pending: () => Promise<PasswordRequest[]>;
  answer: (requestId: number, answer: PasswordAnswer | null) => Promise<void>;
};

const backendSource: PromptSource = {
  subscribe: onPasswordRequest,
  pending: pendingPasswordRequests,
  answer: answerPassword,
};

/** Adds requests to the queue, each once (events and the pending list overlap). */
export function enqueue(queue: PasswordRequest[], added: PasswordRequest[]): PasswordRequest[] {
  const fresh = added.filter(
    (request, index) =>
      !queue.some((q) => q.requestId === request.requestId) &&
      added.findIndex((a) => a.requestId === request.requestId) === index,
  );
  return fresh.length === 0 ? queue : [...queue, ...fresh];
}

/** Asks for one connection's password (decision record 0028). */
export function PasswordPrompt({
  request,
  onAnswer,
}: {
  request: PasswordRequest;
  /** Rejects with why the answer could not be used (the dialog stays open). */
  onAnswer: (answer: PasswordAnswer | null) => Promise<void>;
}) {
  const [cancelling, setCancelling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const form = useDialogForm({
    defaultValues: { password: "", save: request.save },
    onSubmit: ({ value }) =>
      onAnswer({ password: value.password, save: request.canSave && value.save }),
  });
  const save = useStore(form.store, (state) => state.values.save);
  // Stays locked once answered: the queue then removes the request.
  const submitting = useStore(
    form.store,
    (state) => state.isSubmitting || state.isSubmitSuccessful,
  );
  const busy = submitting || cancelling;
  // Not a submit action: Escape also cancels while an answer is on its way, and
  // overlapping submissions would share one `isSubmitting`.
  const cancel = () => {
    setCancelling(true);
    setError(null);
    onAnswer(null).catch((err: unknown) => {
      setError(describeError(err));
      setCancelling(false);
    });
  };
  return (
    <Modal title={`Password for ${request.label}`} onClose={cancel}>
      <form
        className="form"
        onSubmit={(event) => {
          event.preventDefault();
          setError(null);
          form.handleSubmit().catch((err: unknown) => setError(describeError(err)));
        }}
        noValidate
      >
        {request.wrong && (
          <p className="form-error" role="alert">
            The password was rejected. Enter it again.
          </p>
        )}
        <p className="form-hint">{request.target}</p>
        <form.AppField name="password">
          {(field) => (
            <field.TextField label="Password" type="password" autoComplete="current-password" />
          )}
        </form.AppField>
        {request.canSave && (
          <form.AppField name="save">
            {(field) => <field.CheckboxField label="Save in keychain" />}
          </form.AppField>
        )}
        <p className="form-hint">
          {request.canSave && save
            ? "Stored in the keychain; the connection then uses it."
            : "Kept in memory until querymoon quits."}
        </p>
        {error && (
          <p className="form-error" role="alert">
            {error}
          </p>
        )}
        <div className="modal-actions">
          <span className="modal-actions-spacer" />
          <button type="button" onClick={cancel} disabled={busy}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={busy}>
            Connect
          </button>
        </div>
      </form>
    </Modal>
  );
}

/**
 * Shows the backend's password requests one at a time. They may come from any
 * action, also a run started in Neovim.
 */
export function PasswordPrompts({ source = backendSource }: { source?: PromptSource }) {
  const [queue, setQueue] = useState<PasswordRequest[]>([]);
  useEffect(() => {
    let active = true;
    let unsubscribe: (() => void) | undefined;
    source
      .subscribe((request) => setQueue((current) => enqueue(current, [request])))
      .then((unlisten) => {
        if (active) {
          unsubscribe = unlisten;
        } else {
          unlisten();
        }
      })
      .catch(() => {});
    source
      .pending()
      .then((pending) => active && setQueue((current) => enqueue(current, pending)))
      .catch(() => {});
    return () => {
      active = false;
      unsubscribe?.();
    };
  }, [source]);
  const request = queue[0];
  if (!request) {
    return null;
  }
  const onAnswer = (answer: PasswordAnswer | null) =>
    source
      .answer(request.requestId, answer)
      .then(() => setQueue((current) => current.filter((q) => q.requestId !== request.requestId)));
  // Keyed: a new request starts with an empty field.
  return <PasswordPrompt key={request.requestId} request={request} onAnswer={onAnswer} />;
}
