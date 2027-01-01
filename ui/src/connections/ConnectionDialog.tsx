import { type FormEvent, useEffect, useId, useState } from "react";
import {
  type ConnectionConfig,
  type ConnectionDetails,
  connectionDetails,
  type PasswordChange,
  pickSqliteFile,
  saveConnection,
  testConnection,
} from "../backend";
import { describeError } from "../errorForwarding";
import { errorProps, Field, type FieldError, FormSelect } from "./Field";
import {
  type ConnectionForm,
  type Engine,
  emptyForm,
  formFromDetails,
  isServer,
  passwordChange,
  testPassword,
  toConfig,
  validate,
  withEngine,
} from "./form";
import { Modal } from "./Modal";

export type ConnectionBackend = {
  details: (id: string) => Promise<ConnectionDetails>;
  save: (
    id: string,
    create: boolean,
    config: ConnectionConfig,
    password: PasswordChange,
  ) => Promise<void>;
  test: (id: string, config: ConnectionConfig, password: string | null) => Promise<string>;
  /** Asks for a database file; `null` if cancelled. */
  pickFile: () => Promise<string | null>;
};

export const defaultConnectionBackend: ConnectionBackend = {
  details: connectionDetails,
  save: saveConnection,
  test: testConnection,
  pickFile: pickSqliteFile,
};

type TestState =
  | { state: "idle" }
  | { state: "running" }
  | { state: "ok"; version: string }
  | { state: "failed"; message: string };

/** Create or edit a connection. */
export function ConnectionDialog({
  editId,
  backend = defaultConnectionBackend,
  onClose,
  onSaved,
}: {
  /** The connection to edit; absent to create a new one. */
  editId?: string;
  backend?: ConnectionBackend;
  onClose: () => void;
  onSaved: (id: string) => void;
}) {
  const creating = editId === undefined;
  const [form, setForm] = useState<ConnectionForm | null>(creating ? emptyForm() : null);
  const [hasStoredPassword, setHasStoredPassword] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [test, setTest] = useState<TestState>({ state: "idle" });
  const [choosing, setChoosing] = useState(false);
  const [pickError, setPickError] = useState<string | null>(null);
  const errorId = useId();
  const locked = saving || choosing || test.state === "running";
  useEffect(() => {
    if (editId === undefined) {
      return;
    }
    let active = true;
    backend.details(editId).then(
      (details) => {
        if (active) {
          setForm(formFromDetails(details));
          setHasStoredPassword(details.hasStoredPassword);
        }
      },
      (err: unknown) => active && setLoadError(describeError(err)),
    );
    return () => {
      active = false;
    };
  }, [editId, backend]);

  const title = creating ? "New connection" : `Edit connection ${editId}`;
  if (loadError) {
    return (
      <Modal title={title} onClose={onClose}>
        <p className="form-error" role="alert">
          {loadError}
        </p>
        <div className="modal-actions">
          <button type="button" onClick={onClose}>
            Close
          </button>
        </div>
      </Modal>
    );
  }
  if (!form) {
    return (
      <Modal title={title} onClose={onClose}>
        <p className="placeholder">Loading…</p>
      </Modal>
    );
  }

  const errors = validate(form);
  const fieldError = (key: keyof ConnectionForm): FieldError | undefined => {
    const message = touched ? errors[key] : undefined;
    return message ? { id: `${errorId}-${key}`, message } : undefined;
  };
  const valid = Object.keys(errors).length === 0;
  const update = (patch: Partial<ConnectionForm>) => {
    setForm({ ...form, ...patch });
    setTest({ state: "idle" });
  };
  const text = (key: keyof ConnectionForm) => ({
    value: String(form[key]),
    onChange: (event: { target: { value: string } }) => update({ [key]: event.target.value }),
    ...errorProps(fieldError(key)),
  });

  const chooseFile = async () => {
    setChoosing(true);
    setPickError(null);
    try {
      const path = await backend.pickFile();
      if (path !== null) {
        update({ path });
      }
    } catch (err) {
      setPickError(describeError(err));
    } finally {
      setChoosing(false);
    }
  };

  const runTest = () => {
    setTouched(true);
    if (!valid) {
      return;
    }
    // The form stays locked until the test settled, so its result belongs to
    // the form as shown.
    setTest({ state: "running" });
    backend.test(form.id, toConfig(form), testPassword(form)).then(
      (version) => setTest({ state: "ok", version }),
      (err: unknown) => setTest({ state: "failed", message: describeError(err) }),
    );
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    setTouched(true);
    if (!valid) {
      return;
    }
    setSaving(true);
    setSaveError(null);
    backend
      .save(form.id, creating, toConfig(form), passwordChange(form, hasStoredPassword))
      .then(
        () => onSaved(form.id),
        (err: unknown) => setSaveError(describeError(err)),
      )
      .finally(() => setSaving(false));
  };

  const server = isServer(form);
  const mysql = form.engine === "mysql";
  return (
    <Modal title={title} onClose={onClose}>
      <form className="form" onSubmit={submit} noValidate>
        {/* Cancel stays available while the fields are locked. */}
        <fieldset className="form-fields" disabled={locked}>
          <div className="form-row">
            <Field label="Id (directory name)" error={fieldError("id")}>
              <input {...text("id")} disabled={!creating} spellCheck={false} />
            </Field>
            <Field label="Display name">
              <input {...text("name")} placeholder={form.id || "optional"} />
            </Field>
          </div>
          <Field label="Engine">
            <FormSelect
              value={form.engine}
              onChange={(e) => {
                setForm(withEngine(form, e.target.value as Engine));
                setTest({ state: "idle" });
              }}
            >
              <option value="postgres">PostgreSQL</option>
              <option value="mysql">MySQL / MariaDB</option>
              <option value="sqlite">SQLite</option>
            </FormSelect>
          </Field>
          {server ? (
            <>
              <div className="form-row">
                <Field label="Host" error={fieldError("host")}>
                  <input {...text("host")} spellCheck={false} />
                </Field>
                <Field label="Port" error={fieldError("port")}>
                  <input {...text("port")} inputMode="numeric" className="form-port" />
                </Field>
              </div>
              <div className="form-row">
                <Field label={mysql ? "Default database" : "Database"}>
                  <input
                    {...text("database")}
                    placeholder={mysql ? "optional" : form.user || "same as user"}
                    spellCheck={false}
                  />
                </Field>
                <Field label="User" error={fieldError("user")}>
                  <input {...text("user")} spellCheck={false} />
                </Field>
              </div>
              <Field label="TLS">
                <FormSelect
                  value={form.sslMode}
                  onChange={(e) => update({ sslMode: e.target.value as ConnectionForm["sslMode"] })}
                >
                  <option value="prefer">prefer</option>
                  <option value="require">require</option>
                  <option value="disable">disable</option>
                </FormSelect>
              </Field>
              <Field label="Password source">
                <FormSelect
                  value={form.passwordKind}
                  onChange={(e) =>
                    update({ passwordKind: e.target.value as ConnectionForm["passwordKind"] })
                  }
                >
                  <option value="keyring">Stored in the keychain</option>
                  <option value="prompt">Ask (keep until restart)</option>
                  <option value="env">From an environment variable</option>
                  <option value="command">From command output</option>
                  <option value="none">No password</option>
                </FormSelect>
              </Field>
              {form.passwordKind === "keyring" && (
                <>
                  <Field
                    label={
                      hasStoredPassword ? "New password (empty keeps the stored one)" : "Password"
                    }
                  >
                    <input type="password" autoComplete="new-password" {...text("password")} />
                  </Field>
                  {hasStoredPassword && (
                    <label className="form-check">
                      <input
                        type="checkbox"
                        checked={form.clearStoredPassword}
                        onChange={(e) => update({ clearStoredPassword: e.target.checked })}
                      />
                      Remove the stored password
                    </label>
                  )}
                </>
              )}
              {form.passwordKind === "prompt" && (
                <>
                  <Field label="Password">
                    <input type="password" autoComplete="current-password" {...text("password")} />
                  </Field>
                  <p className="form-hint">
                    Kept in memory until querymoon quits, never stored; asked for when connecting
                    without one.
                  </p>
                </>
              )}
              {form.passwordKind === "env" && (
                <Field label="Environment variable" error={fieldError("envVar")}>
                  <input
                    {...text("envVar")}
                    placeholder={mysql ? "MYSQL_PWD" : "PGPASSWORD"}
                    spellCheck={false}
                  />
                </Field>
              )}
              {form.passwordKind === "command" && (
                <>
                  <Field label="Command" error={fieldError("command")}>
                    {/* An argument may contain line breaks, which an input drops. */}
                    <textarea
                      rows={2}
                      {...text("command")}
                      placeholder="e.g. ./get-db-token"
                      autoCapitalize="off"
                      autoCorrect="off"
                      spellCheck={false}
                    />
                  </Field>
                  <p className="form-hint">
                    Enter a program or script that prints your database password or token. It runs
                    without a shell. Use quotes to group words. querymoon keeps the password in
                    memory until the server rejects it.
                  </p>
                </>
              )}
            </>
          ) : (
            <Field label="Database file" error={fieldError("path")}>
              <div className="form-file">
                <input
                  {...text("path")}
                  placeholder="app.db, ~/data/app.db or /abs/path"
                  spellCheck={false}
                />
                <button type="button" onClick={chooseFile}>
                  Choose…
                </button>
              </div>
            </Field>
          )}
          <Field label="UPDATE or DELETE without WHERE">
            <FormSelect
              value={form.unfilteredWrites}
              onChange={(e) =>
                update({ unfilteredWrites: e.target.value as ConnectionForm["unfilteredWrites"] })
              }
            >
              <option value="ask">Ask before running</option>
              <option value="allow">Run without asking</option>
              <option value="refuse">Refuse</option>
            </FormSelect>
          </Field>
        </fieldset>
        <p className="form-hint">Saved to connections/{form.id || "<id>"}/connection.toml</p>
        {test.state !== "idle" && (
          <p
            className={test.state === "failed" ? "form-test form-error" : "form-test"}
            role={test.state === "failed" ? "alert" : "status"}
          >
            {test.state === "running" && "Testing…"}
            {test.state === "ok" && `Connected: ${test.version}`}
            {test.state === "failed" && test.message}
          </p>
        )}
        {pickError && !server && (
          <p className="form-error" role="alert">
            {pickError}
          </p>
        )}
        {saveError && (
          <p className="form-error" role="alert">
            {saveError}
          </p>
        )}
        <div className="modal-actions">
          <button type="button" onClick={runTest} disabled={locked}>
            Test connection
          </button>
          <span className="modal-actions-spacer" />
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={locked}>
            {creating ? "Create" : "Save"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
