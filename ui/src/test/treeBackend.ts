import type {
  CatalogOutline,
  ConnectionSummary,
  NodeRef,
  RevealTarget,
  TreeNode,
  TreeState,
} from "../backend";
import type { TreeBackend } from "../tree/useConnectionTree";

export function summary(id: string, overrides: Partial<ConnectionSummary> = {}): ConnectionSummary {
  return {
    id,
    label: id,
    engine: "sqlite",
    configError: null,
    status: { state: "disconnected" },
    ...overrides,
  };
}

/** Children per node ref kind for one SQLite-like connection. */
export function defaultChildren(ref: NodeRef): TreeNode[] {
  const connectionId = ref.connectionId;
  switch (ref.kind) {
    case "connection":
      return [
        { kind: "sqlFolder", connectionId, count: 1 },
        { kind: "schema", connectionId, name: "main", isDefault: false },
      ];
    case "sqlFolder":
      return [{ kind: "sqlFile", connectionId, name: "report.sql", path: "/w/report.sql" }];
    case "database":
      return [{ kind: "schema", connectionId, name: "public", isDefault: false }];
    case "schema":
      return [{ kind: "group", connectionId, schema: ref.schema, group: "table", count: 1 }];
    case "group":
      return [
        {
          kind: "relation",
          connectionId,
          schema: ref.schema,
          name: "users",
          relationKind: "table",
          indexable: true,
          materialized: false,
        },
      ];
    case "relation": {
      const folder = { connectionId, schema: ref.schema, relation: ref.relation };
      return [
        { kind: "folder", ...folder, folder: "columns" },
        ...(ref.indexable
          ? [{ kind: "folder" as const, ...folder, folder: "indexes" as const }]
          : []),
        ...(ref.relationKind === "table"
          ? [
              { kind: "folder" as const, ...folder, folder: "constraints" as const },
              { kind: "folder" as const, ...folder, folder: "triggers" as const },
            ]
          : []),
      ];
    }
    case "folder":
      if (ref.folder === "triggers") {
        return [
          {
            kind: "trigger",
            name: "users_stamp",
            timing: "before",
            events: ["insert", "update"],
            statement: false,
            enabled: true,
          },
        ];
      }
      if (ref.folder === "constraints") {
        return [
          {
            kind: "constraint",
            name: "users_pkey",
            constraintKind: "primaryKey",
            columns: ["id"],
            references: null,
            definition: null,
          },
          {
            kind: "constraint",
            name: "users_team_fkey",
            constraintKind: "foreignKey",
            columns: ["team_id"],
            references: {
              schema: null,
              table: "teams",
              columns: ["id"],
              onDelete: "cascade",
              onUpdate: null,
            },
            definition: null,
          },
        ];
      }
      return ref.folder === "columns"
        ? [
            {
              kind: "column",
              name: "id",
              dataType: "integer",
              nullable: false,
              primaryKey: true,
              foreignKey: false,
            },
            {
              kind: "column",
              name: "name",
              dataType: "text",
              nullable: true,
              primaryKey: false,
              foreignKey: false,
            },
            {
              kind: "column",
              name: "team_id",
              dataType: "integer",
              nullable: true,
              primaryKey: false,
              foreignKey: true,
            },
          ]
        : [
            {
              kind: "index",
              name: "users_name",
              columns: ["name"],
              unique: true,
              primaryKey: false,
              constraint: false,
              method: null,
              partial: false,
              predicate: null,
            },
          ];
  }
}

/** A controllable tree backend: records calls, lets tests fire change events. */
export function fakeTreeBackend(
  connections: ConnectionSummary[] = [summary("local")],
  children: (ref: NodeRef) => Promise<TreeNode[]> = (ref) => Promise.resolve(defaultChildren(ref)),
  outline: (id: string) => Promise<CatalogOutline | null> = () => Promise.resolve(null),
  remembered: Promise<TreeState> = Promise.resolve({ expanded: [], selected: null }),
) {
  const saved: TreeState[] = [];
  const outlined: string[] = [];
  let onChanged: (() => void) | undefined;
  let onReveal: ((target: RevealTarget) => void) | undefined;
  const refreshed: string[] = [];
  const calls: NodeRef[] = [];
  const reloaded: string[] = [];
  const disconnected: string[] = [];
  const switched: string[] = [];
  let failSwitch: string | null = null;
  let list = connections;
  const backend: TreeBackend = {
    list: () => Promise.resolve(list),
    children: (ref) => {
      calls.push(ref);
      return children(ref);
    },
    reloadChildren: (id) => {
      reloaded.push(id);
      return children({ kind: "connection", connectionId: id });
    },
    disconnect: (id) => {
      disconnected.push(id);
      return Promise.resolve();
    },
    onChanged: (handler) => {
      onChanged = handler;
      return Promise.resolve(() => {
        onChanged = undefined;
      });
    },
    refresh: (id) => {
      refreshed.push(id);
      return Promise.resolve();
    },
    onReveal: (handler) => {
      onReveal = handler;
      return Promise.resolve(() => {
        onReveal = undefined;
      });
    },
    switchDatabase: (id, database) => {
      switched.push(`${id} ${database}`);
      return failSwitch ? Promise.reject(failSwitch) : Promise.resolve();
    },
    outline: (id) => {
      outlined.push(id);
      return outline(id);
    },
    loadState: () => remembered,
    saveState: (state) => {
      saved.push(state);
      return Promise.resolve();
    },
  };
  return {
    backend,
    calls,
    /** Connections reloaded because files changed. */
    reloaded,
    disconnected,
    /** `<connection> <database>` per switch. */
    switched,
    failSwitch: (message: string | null) => {
      failSwitch = message;
    },

    setList: (next: ConnectionSummary[]) => {
      list = next;
    },
    fireChanged: () => onChanged?.(),
    fireReveal: (target: RevealTarget) => onReveal?.(target),
    refreshed,
    /** Connections whose catalog outline was asked for. */
    outlined,
    /** Tree states saved, oldest first. */
    saved,
  };
}
