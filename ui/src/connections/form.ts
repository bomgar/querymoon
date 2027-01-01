import type {
  ConnectionConfig,
  ConnectionDetails,
  PasswordChange,
  PasswordSource,
  SslMode,
  UnfilteredWrites,
} from "../backend";
import { formatCommand, parseCommand } from "./command";

export type PasswordKind = "keyring" | "prompt" | "none" | "env" | "command";

/** The engines the dialog offers. */
export type Engine = "postgres" | "mysql" | "sqlite";

/** Engines that connect to a server (host, port, user, password). */
export type ServerEngine = Exclude<Engine, "sqlite">;

/** Default ports of the server engines. */
export const DEFAULT_PORTS: Record<ServerEngine, string> = { postgres: "5432", mysql: "3306" };

/** Whether the form describes a server connection (not a SQLite file). */
export function isServer(form: ConnectionForm): form is ConnectionForm & { engine: ServerEngine } {
  return form.engine !== "sqlite";
}

/**
 * The form after choosing another engine: a port that was the old engine's
 * default becomes the new one's.
 */
export function withEngine(form: ConnectionForm, engine: Engine): ConnectionForm {
  const defaults: string[] = Object.values(DEFAULT_PORTS);
  const port =
    engine !== "sqlite" && defaults.includes(form.port) ? DEFAULT_PORTS[engine] : form.port;
  return { ...form, engine, port };
}

/** Everything the connection dialog edits, as strings where inputs need them. */
export type ConnectionForm = {
  id: string;
  name: string;
  engine: Engine;
  host: string;
  port: string;
  database: string;
  user: string;
  sslMode: SslMode;
  passwordKind: PasswordKind;
  envVar: string;
  /** A command line, see `parseCommand`. */
  command: string;
  /** New password: stored in the keychain, or kept in memory for "prompt"; empty keeps the current one. */
  password: string;
  clearStoredPassword: boolean;
  path: string;
  /** UPDATE and DELETE without WHERE. */
  unfilteredWrites: UnfilteredWrites;
};

export type FormErrors = Partial<Record<keyof ConnectionForm, string>>;

export function emptyForm(): ConnectionForm {
  return {
    id: "",
    name: "",
    engine: "postgres",
    host: "localhost",
    port: "5432",
    database: "",
    user: "",
    sslMode: "prefer",
    passwordKind: "keyring",
    envVar: "",
    command: "",
    password: "",
    clearStoredPassword: false,
    path: "",
    unfilteredWrites: "ask",
  };
}

export function formFromDetails(details: ConnectionDetails): ConnectionForm {
  const form = {
    ...emptyForm(),
    id: details.id,
    name: details.config.name ?? "",
    unfilteredWrites: details.config.unfilteredWrites,
  };
  const engine = details.config.engine;
  if (engine.engine === "sqlite") {
    return { ...form, engine: "sqlite", path: engine.path };
  }
  return {
    ...form,
    engine: engine.engine,
    host: engine.host,
    port: String(engine.port),
    database: engine.database ?? "",
    user: engine.user,
    sslMode: engine.sslMode,
    passwordKind: engine.password.kind,
    envVar: engine.password.kind === "env" ? engine.password.var : "",
    command: engine.password.kind === "command" ? formatCommand(engine.password.var) : "",
  };
}

/** Same rules as the backend's `ConnectionId`. */
export function idError(id: string): string | undefined {
  if (id === "") {
    return "required";
  }
  if (id.length > 64) {
    return "at most 64 characters";
  }
  if (id.startsWith(".")) {
    return "must not start with '.'";
  }
  if (!/^[A-Za-z0-9._-]+$/.test(id)) {
    return "only letters, digits, '-', '_' and '.'";
  }
  return undefined;
}

/** Field errors; an empty object means the form can be saved. */
export function validate(form: ConnectionForm): FormErrors {
  const errors: FormErrors = {};
  const id = idError(form.id);
  if (id) {
    errors.id = id;
  }
  if (form.engine === "sqlite") {
    if (!form.path.trim()) {
      errors.path = "required";
    }
    return errors;
  }
  if (!form.host.trim()) {
    errors.host = "required";
  }
  const port = Number(form.port);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    errors.port = "1–65535";
  }
  if (!form.user.trim()) {
    errors.user = "required";
  }
  if (form.passwordKind === "env" && !form.envVar.trim()) {
    errors.envVar = "required";
  }
  if (form.passwordKind === "command") {
    const command = parseCommand(form.command);
    if (!command) {
      errors.command =
        "a quote is not closed, the last backslash escapes nothing, or $'…' is not $'\\r'";
    } else if (!command[0]?.trim()) {
      errors.command = "required";
    }
  }
  return errors;
}

function passwordSource(form: ConnectionForm): PasswordSource {
  switch (form.passwordKind) {
    case "env":
      return { kind: "env", var: form.envVar.trim() };
    case "command":
      return { kind: "command", var: parseCommand(form.command) ?? [] };
    default:
      return { kind: form.passwordKind };
  }
}

/** The config to save or test. Assumes `validate(form)` passed. */
export function toConfig(form: ConnectionForm): ConnectionConfig {
  const common = {
    name: form.name.trim() || null,
    unfilteredWrites: form.unfilteredWrites,
  };
  if (form.engine === "sqlite") {
    return { ...common, engine: { engine: "sqlite", path: form.path.trim() } };
  }
  const user = form.user.trim();
  const server = {
    host: form.host.trim(),
    port: Number(form.port),
    user,
    sslMode: form.sslMode,
    password: passwordSource(form),
  } as const;
  if (form.engine === "mysql") {
    // The default database is optional.
    return {
      ...common,
      engine: { engine: "mysql", ...server, database: form.database.trim() || null },
    };
  }
  return {
    ...common,
    engine: { engine: "postgres", ...server, database: form.database.trim() || user },
  };
}

/** Whether the form's password field is shown: keychain, or asked and kept until restart. */
export function takesPassword(form: ConnectionForm): boolean {
  return isServer(form) && (form.passwordKind === "keyring" || form.passwordKind === "prompt");
}

/** How the stored keychain password (or the one kept in memory) changes on save. */
export function passwordChange(form: ConnectionForm, hasStoredPassword: boolean): PasswordChange {
  const usesKeychain = isServer(form) && form.passwordKind === "keyring";
  if (usesKeychain && form.password !== "") {
    return { action: "set", value: form.password };
  }
  if (isServer(form) && form.passwordKind === "prompt" && form.password !== "") {
    // Kept in memory until querymoon quits; a stored password is removed.
    return { action: "remember", value: form.password };
  }
  if (hasStoredPassword && (!usesKeychain || form.clearStoredPassword)) {
    // A stored password nobody uses anymore should not linger in the keychain.
    return { action: "clear" };
  }
  return { action: "keep" };
}

/** Password for "Test connection": the typed one, else let the backend resolve it. */
export function testPassword(form: ConnectionForm): string | null {
  return takesPassword(form) && form.password !== "" ? form.password : null;
}
