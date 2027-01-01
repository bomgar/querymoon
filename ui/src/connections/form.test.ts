import { describe, expect, it } from "vitest";
import {
  type ConnectionForm,
  emptyForm,
  formFromDetails,
  idError,
  passwordChange,
  takesPassword,
  testPassword,
  toConfig,
  validate,
  withEngine,
} from "./form";

const pg = (patch: Partial<ConnectionForm> = {}): ConnectionForm => ({
  ...emptyForm(),
  id: "local",
  user: "me",
  ...patch,
});

describe("connection form", () => {
  it("validates ids like the backend", () => {
    expect(idError("prod-db.1_x")).toBeUndefined();
    expect(idError("")).toBe("required");
    expect(idError(".x")).toContain("start");
    expect(idError("a/b")).toContain("only");
    expect(idError("x".repeat(65))).toContain("64");
  });

  it("validates postgres and sqlite fields", () => {
    expect(validate(pg())).toEqual({});
    expect(validate(pg({ host: " ", port: "0", user: "" }))).toEqual({
      host: "required",
      port: "1–65535",
      user: "required",
    });
    expect(validate(pg({ port: "5432.5" })).port).toBeDefined();
    expect(validate(pg({ passwordKind: "env", envVar: "" })).envVar).toBe("required");
    expect(validate(pg({ passwordKind: "command", command: " " })).command).toBe("required");
    expect(validate(pg({ passwordKind: "command", command: "'' x" })).command).toBe("required");
    expect(validate(pg({ passwordKind: "command", command: "cli 'x" })).command).toMatch(/quote/);
    expect(validate(pg({ passwordKind: "command", command: "cli $'\\n'" })).command).toContain(
      "$'\\r'",
    );
    expect(validate(pg({ passwordKind: "command", command: "cli 'x'" }))).toEqual({});
    expect(validate({ ...emptyForm(), id: "f", engine: "sqlite", path: "" })).toEqual({
      path: "required",
    });
  });

  it("builds MySQL configs with an optional default database", () => {
    const my = pg({ engine: "mysql", port: "3306" });
    expect(toConfig(my)).toEqual({
      name: null,
      unfilteredWrites: "ask",
      engine: {
        engine: "mysql",
        host: "localhost",
        port: 3306,
        database: null,
        user: "me",
        sslMode: "prefer",
        password: { kind: "keyring" },
      },
    });
    expect(toConfig({ ...my, database: " shop " }).engine).toMatchObject({ database: "shop" });
    const details = {
      id: "my",
      hasStoredPassword: false,
      config: { name: null, unfilteredWrites: "ask" as const, engine: toConfig(my).engine },
    };
    expect(formFromDetails(details)).toMatchObject({ engine: "mysql", database: "", port: "3306" });
    expect(takesPassword(my)).toBe(true);
    expect(passwordChange({ ...my, password: "pw" }, false)).toEqual({
      action: "set",
      value: "pw",
    });
    expect(passwordChange({ ...my, passwordKind: "prompt", password: "pw" }, false)).toEqual({
      action: "remember",
      value: "pw",
    });
  });

  it("keeps the setting for writes without WHERE for every engine", () => {
    for (const engine of ["postgres", "mysql", "sqlite"] as const) {
      const config = toConfig(pg({ engine, path: "a.db", unfilteredWrites: "refuse" }));
      expect(config.unfilteredWrites).toBe("refuse");
      const details = { id: "local", hasStoredPassword: false, config };
      expect(formFromDetails(details).unfilteredWrites).toBe("refuse");
    }
  });

  it("switches default ports with the engine", () => {
    expect(withEngine(pg(), "mysql")).toMatchObject({ engine: "mysql", port: "3306" });
    expect(withEngine(pg({ engine: "mysql", port: "3306" }), "postgres").port).toBe("5432");
    expect(withEngine(pg({ port: "6000" }), "mysql").port).toBe("6000");
    expect(withEngine(pg(), "sqlite")).toMatchObject({ engine: "sqlite", port: "5432" });
  });

  it("builds configs", () => {
    expect(toConfig(pg({ name: " ", database: "" }))).toEqual({
      name: null,
      unfilteredWrites: "ask",
      engine: {
        engine: "postgres",
        host: "localhost",
        port: 5432,
        database: "me",
        user: "me",
        sslMode: "prefer",
        password: { kind: "keyring" },
      },
    });
    const env = toConfig(pg({ name: "Local", passwordKind: "env", envVar: " PGPASS " }));
    expect(env.name).toBe("Local");
    expect(env.engine).toMatchObject({ password: { kind: "env", var: "PGPASS" } });
    const command = toConfig(pg({ passwordKind: "command", command: "cli 'a b'" }));
    expect(command.engine).toMatchObject({ password: { kind: "command", var: ["cli", "a b"] } });
    expect(toConfig(pg({ passwordKind: "none" })).engine).toMatchObject({
      password: { kind: "none" },
    });
    expect(toConfig(pg({ passwordKind: "prompt" })).engine).toMatchObject({
      password: { kind: "prompt" },
    });
    expect(toConfig({ ...emptyForm(), id: "f", engine: "sqlite", path: " app.db " })).toEqual({
      name: null,
      unfilteredWrites: "ask",
      engine: { engine: "sqlite", path: "app.db" },
    });
  });

  it("round-trips details into a form", () => {
    const details = {
      id: "local",
      hasStoredPassword: true,
      config: toConfig(
        pg({ name: "N", port: "6543", passwordKind: "env", envVar: "X", sslMode: "require" }),
      ),
    };
    const form = formFromDetails(details);
    expect(form).toMatchObject({
      id: "local",
      name: "N",
      port: "6543",
      envVar: "X",
      sslMode: "require",
    });
    expect(toConfig(form)).toEqual(details.config);
    const sqlite = formFromDetails({
      id: "f",
      hasStoredPassword: false,
      config: {
        name: null,
        unfilteredWrites: "ask" as const,
        engine: { engine: "sqlite", path: "a.db" },
      },
    });
    expect(sqlite).toMatchObject({ engine: "sqlite", path: "a.db", name: "" });
  });

  it("decides password changes", () => {
    expect(passwordChange(pg({ password: "pw" }), false)).toEqual({ action: "set", value: "pw" });
    expect(passwordChange(pg(), true)).toEqual({ action: "keep" });
    expect(passwordChange(pg({ clearStoredPassword: true }), true)).toEqual({ action: "clear" });
    expect(passwordChange(pg({ passwordKind: "env", envVar: "X" }), true)).toEqual({
      action: "clear",
    });
    expect(passwordChange(pg({ passwordKind: "none" }), false)).toEqual({ action: "keep" });
    // Asking instead of the keychain removes the stored password; a typed one is kept in memory.
    expect(passwordChange(pg({ passwordKind: "prompt" }), true)).toEqual({ action: "clear" });
    expect(passwordChange(pg({ passwordKind: "prompt", password: "pw" }), true)).toEqual({
      action: "remember",
      value: "pw",
    });
    expect(passwordChange(pg({ passwordKind: "prompt" }), false)).toEqual({ action: "keep" });
    expect(passwordChange({ ...emptyForm(), engine: "sqlite", path: "a" }, true)).toEqual({
      action: "clear",
    });
  });

  it("uses a typed password for tests with the keychain and asking sources", () => {
    expect(testPassword(pg({ password: "pw" }))).toBe("pw");
    expect(testPassword(pg())).toBeNull();
    expect(testPassword(pg({ passwordKind: "env", envVar: "X", password: "pw" }))).toBeNull();
    expect(testPassword(pg({ passwordKind: "prompt", password: "pw" }))).toBe("pw");
    // Not typed: the backend asks for it.
    expect(testPassword(pg({ passwordKind: "prompt" }))).toBeNull();
  });
});
