import { revalidateLogic, useStore } from "@tanstack/react-form";
import { useEffect, useState } from "react";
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
import { useDialogForm } from "./dialogForm";
import {
  type ConnectionForm,
  type Engine,
  emptyForm,
  formFromDetails,
  isServer,
  type PasswordKind,
  passwordChange,
  portFor,
  testPassword,
  toConfig,
  validate,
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

/** A connection test and the form values it is about. */
type ConnectionTest = { values: ConnectionForm } & (
  | { state: "running" }
  | { state: "ok"; version: string }
  | { state: "failed"; message: string }
);

const EMPTY = emptyForm();

const ENGINES: Record<Engine, string> = {
  postgres: "PostgreSQL",
  mysql: "MySQL / MariaDB",
  sqlite: "SQLite",
};
const SSL_MODES: Record<ConnectionForm["sslMode"], string> = {
  prefer: "prefer",
  require: "require",
  disable: "disable",
};
const PASSWORD_KINDS: Record<PasswordKind, string> = {
  keyring: "Stored in the keychain",
  prompt: "Ask (keep until restart)",
  env: "From an environment variable",
  none: "No password",
};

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
  const [error, setError] = useState<string | null>(null);
  const [test, setTest] = useState<ConnectionTest | null>(null);
  const runTest = async (values: ConnectionForm) => {
    setTest({ values, state: "running" });
    try {
      const version = await backend.test(values.id, toConfig(values), testPassword(values));
      setTest({ values, state: "ok", version });
    } catch (err) {
      setTest({ values, state: "failed", message: describeError(err) });
    }
  };
  const form = useDialogForm({
    defaultValues: initial ?? EMPTY,
    // Errors show from the first attempt to save or test, then follow the edits.
    validationLogic: revalidateLogic(),
    validators: {
      onDynamic: ({ value }) => {
        const fields = validate(value);
        return Object.keys(fields).length > 0 ? { fields } : undefined;
      },
    },
    onSubmitMeta: { action: "save" } as { action: "save" | "test" },
    onSubmit: async ({ value, meta }) => {
      if (meta.action === "test") {
        return runTest(value);
      }
      setError(null);
      await backend.save(
        value.id,
        creating,
        toConfig(value),
        passwordChange(value, hasStoredPassword),
      );
      onSaved(value.id);
    },
  });
  const values = useStore(form.store, (state) => state.values);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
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

  const chooseFile = () => {
    backend.pickFile().then(
      (path) => path !== null && form.setFieldValue("path", path),
      (err: unknown) => setError(describeError(err)),
    );
  };

  const submit = (action: "save" | "test") => {
    form.handleSubmit({ action }).catch((err: unknown) => setError(describeError(err)));
  };

  const testing = test?.state === "running";
  // Any edit makes new values, which the last test says nothing about.
  const shownTest = testing || test?.values === values ? test : null;
  const mysql = values.engine === "mysql";
  return (
    <Modal title={title} onClose={onClose}>
      <form
        className="form"
        onSubmit={(event) => {
          event.preventDefault();
          submit("save");
        }}
        noValidate
      >
        {/* Locked while a test runs; Cancel (outside) stays available. */}
        <fieldset className="form-fields" disabled={testing}>
          <div className="form-row">
            <form.AppField name="id">
              {(field) => (
                <field.TextField
                  label="Id (directory name)"
                  disabled={!creating}
                  spellCheck={false}
                />
              )}
            </form.AppField>
            <form.AppField name="name">
              {(field) => (
                <field.TextField label="Display name" placeholder={values.id || "optional"} />
              )}
            </form.AppField>
          </div>
          <form.AppField
            name="engine"
            listeners={{
              onChange: ({ value }) => form.setFieldValue("port", (port) => portFor(value, port)),
            }}
          >
            {(field) => <field.SelectField label="Engine" options={ENGINES} />}
          </form.AppField>
          {isServer(values) ? (
            <>
              <div className="form-row">
                <form.AppField name="host">
                  {(field) => <field.TextField label="Host" spellCheck={false} />}
                </form.AppField>
                <form.AppField name="port">
                  {(field) => (
                    <field.TextField label="Port" inputMode="numeric" className="form-port" />
                  )}
                </form.AppField>
              </div>
              <div className="form-row">
                <form.AppField name="database">
                  {(field) => (
                    <field.TextField
                      label={mysql ? "Default database" : "Database"}
                      placeholder={mysql ? "optional" : values.user || "same as user"}
                      spellCheck={false}
                    />
                  )}
                </form.AppField>
                <form.AppField name="user">
                  {(field) => <field.TextField label="User" spellCheck={false} />}
                </form.AppField>
              </div>
              <form.AppField name="sslMode">
                {(field) => <field.SelectField label="TLS" options={SSL_MODES} />}
              </form.AppField>
              <form.AppField name="passwordKind">
                {(field) => <field.SelectField label="Password source" options={PASSWORD_KINDS} />}
              </form.AppField>
              {values.passwordKind === "keyring" && (
                <>
                  <form.AppField name="password">
                    {(field) => (
                      <field.TextField
                        label={
                          hasStoredPassword
                            ? "New password (empty keeps the stored one)"
                            : "Password"
                        }
                        type="password"
                        autoComplete="new-password"
                      />
                    )}
                  </form.AppField>
                  {hasStoredPassword && (
                    <form.AppField name="clearStoredPassword">
                      {(field) => <field.CheckboxField label="Remove the stored password" />}
                    </form.AppField>
                  )}
                </>
              )}
              {values.passwordKind === "prompt" && (
                <>
                  <form.AppField name="password">
                    {(field) => (
                      <field.TextField
                        label="Password"
                        type="password"
                        autoComplete="current-password"
                      />
                    )}
                  </form.AppField>
                  <p className="form-hint">
                    Kept in memory until querymoon quits, never stored; asked for when connecting
                    without one.
                  </p>
                </>
              )}
              {values.passwordKind === "env" && (
                <form.AppField name="envVar">
                  {(field) => (
                    <field.TextField
                      label="Environment variable"
                      placeholder={mysql ? "MYSQL_PWD" : "PGPASSWORD"}
                      spellCheck={false}
                    />
                  )}
                </form.AppField>
              )}
            </>
          ) : (
            <form.AppField name="path">
              {(field) => (
                <field.TextField
                  label="Database file"
                  placeholder="app.db, ~/data/app.db or /abs/path"
                  spellCheck={false}
                  button={
                    <button type="button" onClick={chooseFile}>
                      Choose…
                    </button>
                  }
                />
              )}
            </form.AppField>
          )}
        </fieldset>
        <p className="form-hint">Saved to connections/{values.id || "<id>"}/connection.toml</p>
        {shownTest && (
          <p
            className={shownTest.state === "failed" ? "form-test form-error" : "form-test"}
            role={shownTest.state === "failed" ? "alert" : "status"}
          >
            {shownTest.state === "running" && "Testing…"}
            {shownTest.state === "ok" && `Connected: ${shownTest.version}`}
            {shownTest.state === "failed" && shownTest.message}
          </p>
        )}
        {error && (
          <p className="form-error" role="alert">
            {error}
          </p>
        )}
        <div className="modal-actions">
          <button type="button" onClick={() => submit("test")} disabled={submitting}>
            Test connection
          </button>
          <span className="modal-actions-spacer" />
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={submitting}>
            {creating ? "Create" : "Save"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
