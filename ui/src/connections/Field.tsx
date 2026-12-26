import { IconChevronDown } from "@tabler/icons-react";
import type { ComponentPropsWithoutRef, ReactNode } from "react";

export function FormSelect(props: ComponentPropsWithoutRef<"select">) {
  return (
    <span className="form-select">
      <select {...props} />
      <IconChevronDown size={12} aria-hidden="true" />
    </span>
  );
}

export type FieldError = { id: string; message: string };

/** Links a control to the error its `Field` shows. */
export function errorProps(error: FieldError | undefined) {
  return error ? { "aria-invalid": true, "aria-describedby": error.id } : {};
}

/** A labelled control. The error stays outside the label, so the name does not change. */
export function Field({
  label,
  error,
  children,
}: {
  label: string;
  error?: FieldError;
  children: ReactNode;
}) {
  return (
    <div className="form-field">
      {/* biome-ignore lint/a11y/noLabelWithoutControl: the control is passed as children */}
      <label className="form-field">
        <span className="form-label">{label}</span>
        {children}
      </label>
      {error && (
        <span id={error.id} className="form-error" role="alert">
          {error.message}
        </span>
      )}
    </div>
  );
}
