import { type FormEvent, useCallback, useEffect, useId, useState } from "react";
import { flushSync } from "react-dom";
import {
  type LoadedSettings,
  loadSettings,
  openSettingsFile,
  type SaveOutcome,
  type Setting,
  type SettingChange,
  type SettingName,
  saveSettings,
} from "../backend";
import { errorProps, Field, FormSelect } from "../connections/Field";
import { Modal } from "../connections/Modal";
import { focusEditor } from "../editor/focus";
import { describeError } from "../errorForwarding";
import { type Edits, followsDefault, type SettingErrors, shownValue, toChanges } from "./form";
import styles from "./SettingsDialog.module.css";

export type SettingsBackend = {
  load: () => Promise<LoadedSettings>;
  save: (loaded: string | null, changes: SettingChange[]) => Promise<SaveOutcome>;
  openFile: () => Promise<void>;
};

const defaultBackend: SettingsBackend = {
  load: loadSettings,
  save: saveSettings,
  openFile: openSettingsFile,
};

const labels: Record<SettingName, string> = {
  fontSize: "Text size in points, 7.5 to 18",
  cursorAnimation: "Cursor animation",
  bracketedPaste: "Paste like a terminal",
  pageSize: "Rows fetched at once, up to 10000",
  idleCloseSecs: "Idle result timeout in seconds, 0 for none",
  historyEnabled: "Record executed SQL",
  historyMaxEntries: "Executions kept per connection",
};

const groups: { title: string; names: SettingName[] }[] = [
  { title: "Interface", names: ["fontSize"] },
  { title: "Editor", names: ["cursorAnimation", "bracketedPaste"] },
  { title: "Results", names: ["pageSize", "idleCloseSecs"] },
  { title: "Query history", names: ["historyEnabled", "historyMaxEntries"] },
];

const choices = [
  { value: "smear", label: "Smear" },
  { value: "none", label: "None" },
];

function describeDefault({ default: value }: Setting): string {
  if (typeof value === "boolean") {
    return value ? "on" : "off";
  }
  return choices.find((choice) => choice.value === value)?.label ?? String(value);
}

/** One setting with its default and the way back to it. */
function SettingRow({
  setting,
  edits,
  error,
  onEdit,
}: {
  setting: Setting;
  edits: Edits;
  error?: string;
  onEdit: (value: string | boolean | null) => void;
}) {
  const id = useId();
  const label = `${labels[setting.name]} (default: ${describeDefault(setting)})`;
  const shown = shownValue(setting, edits);
  const fieldError = error ? { id: `${id}-error`, message: error } : undefined;
  return (
    <div className={styles.setting}>
      {typeof shown === "boolean" ? (
        <label className="form-check">
          <input
            id={id}
            type="checkbox"
            checked={shown}
            onChange={(e) => onEdit(e.target.checked)}
          />
          {label}
        </label>
      ) : (
        <Field label={label} error={fieldError}>
          {setting.name === "cursorAnimation" ? (
            <FormSelect
              id={id}
              value={shown}
              onChange={(e) => onEdit(e.target.value)}
              {...errorProps(fieldError)}
            >
              {choices.map((choice) => (
                <option key={choice.value} value={choice.value}>
                  {choice.label}
                </option>
              ))}
            </FormSelect>
          ) : (
            <input
              id={id}
              inputMode="decimal"
              value={shown}
              onChange={(e) => onEdit(e.target.value)}
              {...errorProps(fieldError)}
            />
          )}
        </Field>
      )}
      <button
        type="button"
        aria-label={`Reset ${labels[setting.name]}`}
        disabled={followsDefault(setting, edits)}
        onClick={() => {
          onEdit(null);
          // The button is disabled now and would drop the focus.
          document.getElementById(id)?.focus();
        }}
      >
        Reset
      </button>
    </div>
  );
}

/** Edits querymoon's own settings in `config.toml`, as the file is now. */
export function SettingsDialog({
  backend = defaultBackend,
  onClose,
}: {
  backend?: SettingsBackend;
  onClose: () => void;
}) {
  const [loaded, setLoaded] = useState<LoadedSettings | null>(null);
  const [edits, setEdits] = useState<Edits>({});
  const [errors, setErrors] = useState<SettingErrors>({});
  const [failure, setFailure] = useState<string | null>(null);
  const [fileChanged, setFileChanged] = useState(false);
  const [saving, setSaving] = useState(false);

  const load = useCallback(() => {
    let active = true;
    backend.load().then(
      (settings) => {
        if (active) {
          setLoaded(settings);
          setEdits({});
          setErrors({});
          setFailure(null);
          setFileChanged(false);
        }
      },
      (err: unknown) => active && setFailure(describeError(err)),
    );
    return () => {
      active = false;
    };
  }, [backend]);
  useEffect(load, [load]);

  const openFile = () => {
    setFailure(null);
    backend.openFile().then(
      () => {
        // Release the dialog's focus trap before focusing Neovim.
        flushSync(onClose);
        focusEditor();
      },
      (err: unknown) => setFailure(`Cannot open the file: ${describeError(err)}`),
    );
  };

  const save = (text: string | null, settings: Setting[]) => {
    const { changes, errors } = toChanges(settings, edits);
    setErrors(errors);
    setFailure(null);
    if (Object.keys(errors).length > 0) {
      return;
    }
    if (changes.length === 0) {
      onClose();
      return;
    }
    setSaving(true);
    backend
      .save(text, changes)
      .then(
        (result) => {
          switch (result.outcome) {
            case "saved":
              onClose();
              break;
            case "fileChanged":
              setFileChanged(true);
              break;
            case "rejected":
              setErrors(Object.fromEntries(result.errors.map((e) => [e.name, e.message])));
          }
        },
        (err: unknown) => setFailure(describeError(err)),
      )
      .finally(() => setSaving(false));
  };

  const alert = failure && (
    <p className="form-error" role="alert">
      {failure}
    </p>
  );
  if (!loaded && !failure) {
    // No buttons yet: one would keep the focus from the first setting.
    return (
      <Modal title="Settings" onClose={onClose}>
        <p className="placeholder">Loading…</p>
      </Modal>
    );
  }
  if (loaded?.state !== "ready") {
    return (
      <Modal title="Settings" onClose={onClose}>
        {loaded && (
          <div className="form">
            <p className={`${styles.hint} form-hint`}>
              {loaded.file} has a problem and is not changed here. Fix it in the file, then open the
              settings again.
            </p>
            <pre className={`${styles.problem} form-error`} role="alert">
              {loaded.problem}
            </pre>
          </div>
        )}
        {alert}
        <div className="modal-actions">
          <span className="modal-actions-spacer" />
          <button type="button" onClick={onClose}>
            Close
          </button>
          {loaded && (
            <button type="button" className="primary" onClick={openFile}>
              Open file
            </button>
          )}
        </div>
      </Modal>
    );
  }

  const { file, text, settings } = loaded;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    save(text, settings);
  };
  const edit = (name: SettingName, value: string | boolean | null) => {
    setEdits((current) => ({ ...current, [name]: value }));
    setErrors((current) => ({ ...current, [name]: undefined }));
  };
  return (
    <Modal title="Settings" onClose={onClose}>
      <form className="form" onSubmit={submit} noValidate>
        {groups.map(({ title, names }) => (
          <fieldset key={title} className={styles.group}>
            <legend>{title}</legend>
            {settings
              .filter((setting) => names.includes(setting.name))
              .map((setting) => (
                <SettingRow
                  key={setting.name}
                  setting={setting}
                  edits={edits}
                  error={errors[setting.name]}
                  onEdit={(value) => edit(setting.name, value)}
                />
              ))}
          </fieldset>
        ))}
        <p className={`${styles.hint} form-hint`}>
          Saved to {file}. Restart querymoon to apply changes.
        </p>
        {fileChanged && (
          <p className="form-error" role="alert">
            {file} has changed since the settings were opened. Nothing was saved. Reload to continue
            with the current file and discard your input.
          </p>
        )}
        {alert}
        <div className="modal-actions">
          {fileChanged && (
            <button type="button" onClick={load}>
              Reload
            </button>
          )}
          <span className="modal-actions-spacer" />
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={saving}>
            Save
          </button>
        </div>
      </form>
    </Modal>
  );
}
