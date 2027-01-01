import { vi } from "vitest";
import type { ConnectionConfig, ConnectionDetails, PasswordChange } from "../backend";
import type { ConnectionBackend } from "../connections/ConnectionDialog";

export function fakeConnectionBackend(details?: ConnectionDetails) {
  const save = vi
    .fn<
      (
        id: string,
        create: boolean,
        config: ConnectionConfig,
        password: PasswordChange,
      ) => Promise<void>
    >()
    .mockResolvedValue(undefined);
  const test = vi
    .fn<(id: string, config: ConnectionConfig, password: string | null) => Promise<string>>()
    .mockResolvedValue("PostgreSQL 17.2");
  const pickFile = vi.fn<() => Promise<string | null>>().mockResolvedValue("~/data/app.db");
  const backend: ConnectionBackend = {
    details: (id) =>
      details ? Promise.resolve({ ...details, id }) : Promise.reject(`no connection ${id}`),
    save,
    test,
    pickFile,
  };
  return { backend, save, test, pickFile };
}

export const pgDetails: ConnectionDetails = {
  id: "local",
  hasStoredPassword: true,
  config: {
    name: "Local",
    unfilteredWrites: "ask",
    engine: {
      engine: "postgres",
      host: "db",
      port: 5432,
      database: "app",
      user: "me",
      sslMode: "prefer",
      password: { kind: "keyring" },
    },
  },
};
