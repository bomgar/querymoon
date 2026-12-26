import { createFormHook, createFormHookContexts } from "@tanstack/react-form";
import type { InputHTMLAttributes, ReactNode, Ref } from "react";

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

function SelectField({ label, options }: { label: string; options: Record<string, string> }) {
  const field = useFieldContext<string>();
  return (
    <label className="form-field">
      <span className="form-label">{label}</span>
      <select value={field.state.value} onChange={(e) => field.handleChange(e.target.value)}>
        {Object.entries(options).map(([value, text]) => (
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

/**
 * The form of a dialog, with the app's fields (decision record 0050).
 *
 * Read `isSubmitting` with `useStore` in the component that renders `Modal`, not
 * in `form.Subscribe`: Modal restores focus when it renders.
 */
export const { useAppForm: useDialogForm } = createFormHook({
  fieldContext,
  formContext,
  fieldComponents: { TextField, SelectField, CheckboxField },
  formComponents: {},
});
