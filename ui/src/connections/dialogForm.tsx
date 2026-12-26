import {
  createFormHook,
  createFormHookContexts,
  revalidateLogic,
  useStore,
} from "@tanstack/react-form";
import { type InputHTMLAttributes, type ReactNode, type Ref, useState } from "react";
import { describeError } from "../errorForwarding";

const { fieldContext, formContext, useFieldContext } = createFormHookContexts();

function FieldError() {
  const error: unknown = useFieldContext().state.meta.errors[0];
  return error ? (
    <span className="form-error" role="alert">
      {String(error)}
    </span>
  ) : null;
}

function TextField({
  label,
  button,
  ...input
}: {
  label: string;
  /** Shown next to the input, e.g. to choose a file. */
  button?: ReactNode;
  ref?: Ref<HTMLInputElement>;
} & Omit<InputHTMLAttributes<HTMLInputElement>, "value" | "onChange">) {
  const field = useFieldContext<string>();
  const control = (
    <input
      {...input}
      value={field.state.value}
      onChange={(e) => field.handleChange(e.target.value)}
    />
  );
  return (
    // biome-ignore lint/a11y/noLabelWithoutControl: the input is `control`
    <label className="form-field">
      <span className="form-label">{label}</span>
      {button ? (
        <div className="form-file">
          {control}
          {button}
        </div>
      ) : (
        control
      )}
      <FieldError />
    </label>
  );
}

/**
 * A choice between fixed values. It takes its field as a prop, unlike the other
 * fields: only then are the options checked against the field's type.
 */
export function SelectField<Value extends string>({
  field,
  label,
  options,
}: {
  field: { state: { value: Value }; handleChange: (value: NoInfer<Value>) => void };
  label: string;
  /** The label of every value. */
  options: Record<NoInfer<Value>, string>;
}) {
  return (
    <label className="form-field">
      <span className="form-label">{label}</span>
      <select
        value={field.state.value}
        onChange={(e) => field.handleChange(e.target.value as Value)}
      >
        {Object.entries<string>(options).map(([value, text]) => (
          <option key={value} value={value}>
            {text}
          </option>
        ))}
      </select>
    </label>
  );
}

function CheckboxField({ label }: { label: string }) {
  const field = useFieldContext<boolean>();
  return (
    <label className="form-check">
      <input
        type="checkbox"
        checked={field.state.value}
        onChange={(e) => field.handleChange(e.target.checked)}
      />
      {label}
    </label>
  );
}

const { useAppForm } = createFormHook({
  fieldContext,
  formContext,
  fieldComponents: { TextField, CheckboxField },
  formComponents: {},
});

/**
 * The form of a dialog, with the app's fields and the state of its submission
 * (decision record 0050).
 *
 * Call it in the component that renders `Modal`: Modal restores focus when it
 * renders, so it has to render when controls are disabled or enabled.
 */
export function useDialogForm<Values, Action extends string = never>({
  defaultValues,
  validate,
  onSubmit,
  keepsError,
}: {
  defaultValues: Values;
  /** Errors by field. They show from the first attempt, then follow the edits. */
  validate?: (values: Values) => Partial<Record<keyof Values, string>>;
  /** Gets the action passed to `submit`; what it rejects with becomes `error`. */
  onSubmit: (values: Values, action: Action | undefined) => Promise<void>;
  /** Whether an action leaves the last error in place, being about something else. */
  keepsError?: (action: Action | undefined) => boolean;
}) {
  const [error, setError] = useState<string | null>(null);
  const form = useAppForm({
    defaultValues,
    validationLogic: revalidateLogic(),
    validators: {
      onDynamic: ({ value }: { value: Values }) => {
        const fields = validate?.(value) ?? {};
        return Object.keys(fields).length > 0 ? { fields } : undefined;
      },
    },
    onSubmitMeta: undefined as Action | undefined,
    onSubmit: ({ value, meta }) => {
      if (!keepsError?.(meta)) {
        setError(null);
      }
      return onSubmit(value, meta);
    },
  });
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  const submitted = useStore(form.store, (state) => state.isSubmitSuccessful);
  const submit = (action?: Action) => {
    const done = action === undefined ? form.handleSubmit() : form.handleSubmit(action);
    done.catch((err: unknown) => setError(describeError(err)));
  };
  return {
    form,
    submit,
    submitting,
    /** The last submission succeeded. */
    submitted,
    /** Why the last submission failed; dialogs may also report other failures here. */
    error,
    setError,
  };
}
