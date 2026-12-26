import { useForm, useStore } from "@tanstack/react-form";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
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

function Field({ label, error, children }: { label: string; error?: string; children: ReactNode }) {
  return (
    // biome-ignore lint/a11y/noLabelWithoutControl: the control is passed as children
    <label className="form-field">
      <span className="form-label">{label}</span>
      {children}
      {error && <span className="form-error">{error}</span>}
    </label>
  );
}

/** Props of a text input bound to a form field. */
function text(field: { state: { value: string }; handleChange: (value: string) => void }) {
  return {
    value: field.state.value,
    onChange: (event: { target: { value: string } }) => field.handleChange(event.target.value),
  };
}

const EMPTY = emptyForm();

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
  /** What the form starts with; `null` until the connection to edit is loaded. */
  const [initial, setInitial] = useState<ConnectionForm | null>(creating ? EMPTY : null);
  const [hasStoredPassword, setHasStoredPassword] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  /** Whether saving or testing was tried: errors show from then on. */
  const [attempted, setAttempted] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [test, setTest] = useState<TestState>({ state: "idle" });
  const testing = test.state === "running";
  /** The latest test; editing the form disowns it, so its result is dropped. */
  const latestTest = useRef(0);
  const clearTest = () => {
    latestTest.current += 1;
    setTest({ state: "idle" });
  };
  const form = useForm({
    defaultValues: initial ?? EMPTY,
    listeners: { onChange: clearTest },
    onSubmit: async ({ value }) => {
      await backend.save(
        value.id,
        creating,
        toConfig(value),
        passwordChange(value, hasStoredPassword),
      );
      onSaved(value.id);
    },
  });
  // Read here rather than in form.Subscribe: Modal restores focus when it renders.
  const values = useStore(form.store, (state) => state.values);
  const saving = useStore(form.store, (state) => state.isSubmitting);
  useEffect(() => {
    if (editId === undefined) {
      return;
    }
    let active = true;
    backend.details(editId).then(
      (details) => {
        if (active) {
          setInitial(formFromDetails(details));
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
  if (!initial) {
    return (
      <Modal title={title} onClose={onClose}>
        <p className="placeholder">Loading…</p>
      </Modal>
    );
  }

  const shown = attempted ? validate(values) : {};
  /** Shows the errors from now on; whether there are none. */
  const attempt = () => {
    setAttempted(true);
    return Object.keys(validate(form.state.values)).length === 0;
  };

  const chooseFile = () => {
    backend.pickFile().then(
      (path) => {
        if (path !== null) {
          form.setFieldValue("path", path);
          // The field's listener is gone if the engine changed meanwhile.
          clearTest();
        }
      },
      (err: unknown) => setSaveError(describeError(err)),
    );
  };

  const runTest = () => {
    if (!attempt()) {
      return;
    }
    // The form stays locked until the test settled, so its result belongs to
    // the form as shown.
    clearTest();
    const current = latestTest.current;
    const settle = (result: TestState) => {
      if (latestTest.current === current) {
        setTest(result);
      }
    };
    setTest({ state: "running" });
    const value = form.state.values;
    backend.test(value.id, toConfig(value), testPassword(value)).then(
      (version) => settle({ state: "ok", version }),
      (err: unknown) => settle({ state: "failed", message: describeError(err) }),
    );
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!attempt()) {
      return;
    }
    setSaveError(null);
    form.handleSubmit().catch((err: unknown) => setSaveError(describeError(err)));
  };

  const server = isServer(values);
  const mysql = values.engine === "mysql";
  return (
    <Modal title={title} onClose={onClose}>
      <form className="form" onSubmit={submit} noValidate>
        {/* Locked while a test runs; Cancel (outside) stays available. */}
        <fieldset className="form-fields" disabled={testing}>
          <div className="form-row">
            <form.Field name="id">
              {(field) => (
                <Field label="Id (directory name)" error={shown.id}>
                  <input {...text(field)} disabled={!creating} spellCheck={false} />
                </Field>
              )}
            </form.Field>
            <Field label="Display name">
              <form.Field name="name">
                {(field) => <input {...text(field)} placeholder={values.id || "optional"} />}
              </form.Field>
            </Field>
          </div>
          <Field label="Engine">
            <form.Field name="engine">
              {(field) => (
                <select
                  value={field.state.value}
                  onChange={(e) => {
                    const next = withEngine(form.state.values, e.target.value as Engine);
                    form.setFieldValue("port", next.port);
                    field.handleChange(next.engine);
                  }}
                >
                  <option value="postgres">PostgreSQL</option>
                  <option value="mysql">MySQL / MariaDB</option>
                  <option value="sqlite">SQLite</option>
                </select>
              )}
            </form.Field>
          </Field>
          {server ? (
            <>
              <div className="form-row">
                <form.Field name="host">
                  {(field) => (
                    <Field label="Host" error={shown.host}>
                      <input {...text(field)} spellCheck={false} />
                    </Field>
                  )}
                </form.Field>
                <form.Field name="port">
                  {(field) => (
                    <Field label="Port" error={shown.port}>
                      <input {...text(field)} inputMode="numeric" className="form-port" />
                    </Field>
                  )}
                </form.Field>
              </div>
              <div className="form-row">
                <Field label={mysql ? "Default database" : "Database"}>
                  <form.Field name="database">
                    {(field) => (
                      <input
                        {...text(field)}
                        placeholder={mysql ? "optional" : values.user || "same as user"}
                        spellCheck={false}
                      />
                    )}
                  </form.Field>
                </Field>
                <form.Field name="user">
                  {(field) => (
                    <Field label="User" error={shown.user}>
                      <input {...text(field)} spellCheck={false} />
                    </Field>
                  )}
                </form.Field>
              </div>
              <Field label="TLS">
                <form.Field name="sslMode">
                  {(field) => (
                    <select
                      value={field.state.value}
                      onChange={(e) =>
                        field.handleChange(e.target.value as ConnectionForm["sslMode"])
                      }
                    >
                      <option value="prefer">prefer</option>
                      <option value="require">require</option>
                      <option value="disable">disable</option>
                    </select>
                  )}
                </form.Field>
              </Field>
              <Field label="Password source">
                <form.Field name="passwordKind">
                  {(field) => (
                    <select
                      value={field.state.value}
                      onChange={(e) =>
                        field.handleChange(e.target.value as ConnectionForm["passwordKind"])
                      }
                    >
                      <option value="keyring">Stored in the keychain</option>
                      <option value="prompt">Ask (keep until restart)</option>
                      <option value="env">From an environment variable</option>
                      <option value="none">No password</option>
                    </select>
                  )}
                </form.Field>
              </Field>
              {values.passwordKind === "keyring" && (
                <>
                  <Field
                    label={
                      hasStoredPassword ? "New password (empty keeps the stored one)" : "Password"
                    }
                  >
                    <form.Field name="password">
                      {(field) => (
                        <input type="password" autoComplete="new-password" {...text(field)} />
                      )}
                    </form.Field>
                  </Field>
                  {hasStoredPassword && (
                    <form.Field name="clearStoredPassword">
                      {(field) => (
                        <label className="form-check">
                          <input
                            type="checkbox"
                            checked={field.state.value}
                            onChange={(e) => field.handleChange(e.target.checked)}
                          />
                          Remove the stored password
                        </label>
                      )}
                    </form.Field>
                  )}
                </>
              )}
              {values.passwordKind === "prompt" && (
                <>
                  <Field label="Password">
                    <form.Field name="password">
                      {(field) => (
                        <input type="password" autoComplete="current-password" {...text(field)} />
                      )}
                    </form.Field>
                  </Field>
                  <p className="form-hint">
                    Kept in memory until querymoon quits, never stored; asked for when connecting
                    without one.
                  </p>
                </>
              )}
              {values.passwordKind === "env" && (
                <form.Field name="envVar">
                  {(field) => (
                    <Field label="Environment variable" error={shown.envVar}>
                      <input
                        {...text(field)}
                        placeholder={mysql ? "MYSQL_PWD" : "PGPASSWORD"}
                        spellCheck={false}
                      />
                    </Field>
                  )}
                </form.Field>
              )}
            </>
          ) : (
            <form.Field name="path">
              {(field) => (
                <Field label="Database file" error={shown.path}>
                  <div className="form-file">
                    <input
                      {...text(field)}
                      placeholder="app.db, ~/data/app.db or /abs/path"
                      spellCheck={false}
                    />
                    <button type="button" onClick={chooseFile}>
                      Choose…
                    </button>
                  </div>
                </Field>
              )}
            </form.Field>
          )}
        </fieldset>
        <p className="form-hint">Saved to connections/{values.id || "<id>"}/connection.toml</p>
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
        {saveError && (
          <p className="form-error" role="alert">
            {saveError}
          </p>
        )}
        <div className="modal-actions">
          <button type="button" onClick={runTest} disabled={testing}>
            Test connection
          </button>
          <span className="modal-actions-spacer" />
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={saving || testing}>
            {creating ? "Create" : "Save"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
