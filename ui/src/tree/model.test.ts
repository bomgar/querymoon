import { describe, expect, it } from "vitest";
import type {
  ConstraintInfo,
  GroupKind,
  IndexInfo,
  RoutineInfo,
  TreeNode,
  TriggerInfo,
} from "../backend";
import { defaultChildren, summary } from "../test/treeBackend";
import {
  type ChildState,
  childKey,
  connectionKey,
  constraintDetail,
  ddlTargetOf,
  detailOf,
  displayRows,
  flatten,
  indexDetail,
  isWithin,
  labelOf,
  type Row,
  refOf,
  routineDetail,
  triggerDetail,
} from "./model";

const nodes: TreeNode[] = [
  { kind: "sqlFolder", connectionId: "a", count: 2 },
  { kind: "sqlFile", connectionId: "a", name: "q.sql", path: "/q.sql" },
  { kind: "schema", connectionId: "a", name: "public", isDefault: false },
  { kind: "group", connectionId: "a", schema: "public", group: "view", count: 3 },
  {
    kind: "relation",
    connectionId: "a",
    schema: "public",
    name: "users",
    relationKind: "table",
    indexable: true,
    materialized: false,
  },
  { kind: "folder", connectionId: "a", schema: "public", relation: "users", folder: "columns" },
  { kind: "folder", connectionId: "a", schema: "public", relation: "users", folder: "indexes" },
  {
    kind: "folder",
    connectionId: "a",
    schema: "public",
    relation: "users",
    folder: "constraints",
  },
  {
    kind: "column",
    name: "id",
    dataType: "int",
    nullable: false,
    primaryKey: true,
    foreignKey: false,
  },
  { kind: "index", ...index() },
  { kind: "constraint", ...constraint() },
  { kind: "constraint", ...constraint({ name: null, constraintKind: "check", columns: [] }) },
  { kind: "message", text: "nothing here", error: false },
  {
    kind: "routine",
    name: "add",
    routineKind: "function",
    arguments: "a integer, b integer",
    result: "integer",
  },
  { kind: "sequence", name: "tickets", dataType: "bigint" },
  { kind: "folder", connectionId: "a", schema: "public", relation: "users", folder: "triggers" },
  {
    kind: "trigger",
    name: "stamp",
    timing: "before",
    events: ["insert", "update"],
    statement: false,
    enabled: true,
  },
];

function constraint(overrides: Partial<ConstraintInfo> = {}): ConstraintInfo {
  return {
    name: "users_pkey",
    constraintKind: "primaryKey",
    columns: ["id"],
    references: null,
    definition: null,
    ...overrides,
  };
}

function index(overrides: Partial<IndexInfo> = {}): IndexInfo {
  return {
    name: "users_pkey",
    columns: ["id"],
    unique: true,
    primaryKey: true,
    constraint: true,
    method: "btree",
    partial: false,
    predicate: null,
    ...overrides,
  };
}

describe("tree model", () => {
  it("builds unique keys per node kind", () => {
    const keys = nodes.map((n, i) => childKey("c:a", n, i));
    expect(keys).toEqual([
      "c:a/sql",
      "c:a/f:q.sql",
      "c:a/s:public",
      "c:a/g:view",
      "c:a/r:users",
      "c:a/d:columns",
      "c:a/d:indexes",
      "c:a/d:constraints",
      "c:a/col:id",
      "c:a/i:users_pkey",
      "c:a/k:primaryKey:users_pkey",
      "c:a/k:check:11",
      "c:a/m:12",
      "c:a/fn:add(a integer, b integer)",
      "c:a/seq:tickets",
      "c:a/d:triggers",
      "c:a/t:stamp",
    ]);
    expect(connectionKey("a")).toBe("c:a");
  });

  it("derives refs for expandable nodes only", () => {
    expect(nodes.map(refOf)).toEqual([
      { kind: "sqlFolder", connectionId: "a" },
      null,
      { kind: "schema", connectionId: "a", schema: "public" },
      { kind: "group", connectionId: "a", schema: "public", group: "view" },
      {
        kind: "relation",
        connectionId: "a",
        schema: "public",
        relation: "users",
        relationKind: "table",
        indexable: true,
      },
      { kind: "folder", connectionId: "a", schema: "public", relation: "users", folder: "columns" },
      { kind: "folder", connectionId: "a", schema: "public", relation: "users", folder: "indexes" },
      {
        kind: "folder",
        connectionId: "a",
        schema: "public",
        relation: "users",
        folder: "constraints",
      },
      null,
      null,
      null,
      null,
      null,
      null,
      null,
      {
        kind: "folder",
        connectionId: "a",
        schema: "public",
        relation: "users",
        folder: "triggers",
      },
      null,
    ]);
  });

  it("labels and details nodes", () => {
    expect(nodes.map(labelOf)).toEqual([
      "SQL files",
      "q.sql",
      "public",
      "Views",
      "users",
      "Columns",
      "Indexes",
      "Constraints",
      "id",
      "users_pkey",
      "users_pkey",
      "check",
      "nothing here",
      "add",
      "tickets",
      "Triggers",
      "stamp",
    ]);
    const group = (group: GroupKind) =>
      labelOf({ kind: "group", connectionId: "a", schema: "s", group, count: 1 });
    expect(
      ["table", "function", "procedure", "sequence"].map((g) => group(g as GroupKind)),
    ).toEqual(["Tables", "Functions", "Procedures", "Sequences"]);
    expect(nodes.map(detailOf)).toEqual([
      "2",
      null,
      null,
      "3",
      null,
      null,
      null,
      null,
      "int not null",
      "id · primary key",
      "id · primary key",
      "",
      null,
      "(a integer, b integer) → integer",
      "bigint",
      null,
      "before insert or update",
    ]);
    const column = {
      kind: "column",
      name: "x",
      dataType: "text",
      nullable: true,
      primaryKey: false,
      foreignKey: false,
    } as const;
    expect(detailOf(column)).toBe("text");
    expect(detailOf({ ...column, foreignKey: true })).toBe("text · foreign key");
  });

  it("marks the active database, the only one that expands", () => {
    const active: TreeNode = { kind: "database", connectionId: "a", name: "app", active: true };
    const other: TreeNode = { kind: "database", connectionId: "a", name: "old", active: false };
    expect(childKey("c:a", active, 0)).toBe("c:a/db:app");
    expect(refOf(active)).toEqual({ kind: "database", connectionId: "a", database: "app" });
    expect(refOf(other)).toBeNull();
    expect([active, other].map(labelOf)).toEqual(["app", "old"]);
    expect([active, other].map(detailOf)).toEqual(["active", null]);
  });

  it("marks materialized views", () => {
    const view: TreeNode = {
      kind: "relation",
      connectionId: "a",
      schema: "s",
      name: "v",
      relationKind: "view",
      indexable: true,
      materialized: true,
    };
    expect(detailOf(view)).toBe("materialized");
    expect(detailOf({ ...view, materialized: false })).toBeNull();
  });

  it("describes routines by arguments and result", () => {
    const routine = (overrides: Partial<RoutineInfo>): RoutineInfo => ({
      name: "f",
      routineKind: "function",
      arguments: "",
      result: "void",
      ...overrides,
    });
    expect(routineDetail(routine({}))).toBe("() → void");
    expect(
      routineDetail(routine({ routineKind: "procedure", arguments: "IN a int", result: null })),
    ).toBe("(IN a int)");
    expect(routineDetail(routine({ result: "" }))).toBe("()");
  });

  it("describes triggers by timing, events and markers", () => {
    const trigger: TriggerInfo = {
      name: "t",
      timing: "after",
      events: ["truncate"],
      statement: true,
      enabled: false,
    };
    expect(triggerDetail(trigger)).toBe("after truncate · for each statement · disabled");
    expect(triggerDetail({ ...trigger, events: [], statement: false, enabled: true })).toBe(
      "after",
    );
  });

  it("describes indexes by columns and markers", () => {
    const plain = { primaryKey: false, unique: false, constraint: false };
    expect(indexDetail(index({ ...plain, columns: ["a", "b"] }))).toBe("a, b");
    expect(indexDetail(index({ ...plain, unique: true }))).toBe("id · unique");
    expect(indexDetail(index({ ...plain, unique: true, constraint: true }))).toBe(
      "id · unique constraint",
    );
    expect(
      indexDetail(
        index({ ...plain, method: "gin", partial: true, predicate: "deleted_at IS NULL" }),
      ),
    ).toBe("id · gin · where deleted_at IS NULL");
    expect(indexDetail(index({ ...plain, method: null, partial: true, columns: [] }))).toBe(
      "partial",
    );
  });

  it("describes constraints by columns, target or condition", () => {
    expect(constraintDetail(constraint({ columns: ["a", "b"] }))).toBe("a, b · primary key");
    expect(constraintDetail(constraint({ name: null, columns: ["a", "b"] }))).toBe("a, b");
    expect(constraintDetail(constraint({ name: "u", constraintKind: "unique" }))).toBe(
      "id · unique",
    );
    const target = { schema: null, table: "t", columns: [], onDelete: null, onUpdate: null };
    const fk = (references: ConstraintInfo["references"]) =>
      constraintDetail(constraint({ constraintKind: "foreignKey", columns: ["x"], references }));
    expect(fk(target)).toBe("x → t");
    expect(
      fk({ schema: "shop", table: "t", columns: ["a"], onDelete: "cascade", onUpdate: "set null" }),
    ).toBe("x → shop.t(a) · on delete cascade · on update set null");
    expect(fk(null)).toBe("x");
    expect(
      constraintDetail(
        constraint({ name: "c", constraintKind: "check", columns: [], definition: "(x > 0)" }),
      ),
    ).toBe("check (x > 0)");
    expect(
      constraintDetail(
        constraint({ name: null, constraintKind: "check", columns: [], definition: "(x > 0)" }),
      ),
    ).toBe("(x > 0)");
    expect(
      constraintDetail(
        constraint({
          name: "e",
          constraintKind: "exclusion",
          definition: "USING gist (r WITH &&)",
        }),
      ),
    ).toBe("exclude USING gist (r WITH &&)");
  });

  it("checks key ancestry", () => {
    expect(isWithin("c:a", "c:a")).toBe(true);
    expect(isWithin("c:a/sql", "c:a")).toBe(true);
    expect(isWithin("c:ab", "c:a")).toBe(false);
  });

  it("flattens expanded, loaded nodes in order with levels", () => {
    const connections = [
      summary("a"),
      summary("b"),
      summary("bad", { configError: "broken", engine: null }),
    ];
    const children = new Map<string, ChildState>([
      [
        "c:a",
        { status: "loaded", nodes: defaultChildren({ kind: "connection", connectionId: "a" }) },
      ],
      ["c:a/s:main", { status: "loading" }],
    ]);
    const expanded = new Set(["c:a", "c:a/s:main", "c:bad"]);
    const rows = flatten(connections, expanded, children);
    expect(rows.map((r) => [r.key, r.level, r.expanded])).toEqual([
      ["c:a", 1, true],
      ["c:a/sql", 2, false],
      ["c:a/s:main", 2, true],
      ["c:b", 1, false],
      ["c:bad", 1, false],
    ]);
    expect(rows[0]?.detail).toBe("sqlite");
    expect(rows[4]?.ref).toBeNull();
    expect(rows[1]?.parentKey).toBe("c:a");
  });
});

describe("ddlTargetOf", () => {
  const row = (node: TreeNode, ref: Row["ref"] = null): Row => ({
    key: "k",
    parentKey: "p",
    level: 1,
    item: { type: "node", node },
    ref,
    expanded: false,
    label: "",
    detail: null,
  });
  const group = row(
    { kind: "group", connectionId: "c", schema: "s", group: "function", count: 1 },
    { kind: "group", connectionId: "c", schema: "s", group: "function" },
  );
  const folder = (name: "indexes" | "constraints" | "triggers" | "columns") =>
    row(
      { kind: "folder", connectionId: "c", schema: "s", relation: "t", folder: name },
      { kind: "folder", connectionId: "c", schema: "s", relation: "t", folder: name },
    );
  const index: TreeNode & { kind: "index" } = {
    kind: "index",
    name: "i",
    columns: ["a"],
    unique: true,
    primaryKey: false,
    constraint: true,
    method: null,
    partial: false,
    predicate: null,
  };
  const constraint: TreeNode & { kind: "constraint" } = {
    kind: "constraint",
    name: "k",
    constraintKind: "unique",
    columns: ["a"],
    references: null,
    definition: null,
  };

  it("names relations, routines and sequences with their schema", () => {
    const relation = row({
      kind: "relation",
      connectionId: "c",
      schema: "s",
      name: "t",
      relationKind: "view",
      indexable: false,
      materialized: false,
    });
    expect(ddlTargetOf(relation, undefined, "postgres")).toEqual({
      connectionId: "c",
      object: { kind: "relation", schema: "s", name: "t" },
    });
    const routine = row({
      kind: "routine",
      name: "f",
      routineKind: "function",
      arguments: "a integer",
      result: "integer",
    });
    expect(ddlTargetOf(routine, group, "postgres")).toEqual({
      connectionId: "c",
      object: {
        kind: "routine",
        schema: "s",
        name: "f",
        routineKind: "function",
        arguments: "a integer",
      },
    });
    const sequence = row({ kind: "sequence", name: "q", dataType: "bigint" });
    expect(ddlTargetOf(sequence, group, "postgres")?.object).toEqual({
      kind: "sequence",
      schema: "s",
      name: "q",
    });
    // Without its parent row, a leaf has no schema.
    expect(ddlTargetOf(sequence, undefined, "postgres")).toBeNull();
    expect(ddlTargetOf(row({ kind: "message", text: "x", error: false }), group, null)).toBeNull();
  });

  it("names indexes, constraints and triggers with their table", () => {
    expect(ddlTargetOf(row(index), folder("indexes"), "mysql")).toEqual({
      connectionId: "c",
      object: { kind: "index", schema: "s", relation: "t", name: "i" },
    });
    expect(ddlTargetOf(row(constraint), folder("constraints"), "mysql")?.object).toEqual({
      kind: "constraint",
      schema: "s",
      relation: "t",
      name: "k",
      constraintKind: "unique",
    });
    const trigger = row({
      kind: "trigger",
      name: "g",
      timing: "before",
      events: ["insert"],
      statement: false,
      enabled: true,
    });
    expect(ddlTargetOf(trigger, folder("triggers"), "sqlite")?.object).toEqual({
      kind: "trigger",
      schema: "s",
      relation: "t",
      name: "g",
    });
    const column = row({
      kind: "column",
      name: "a",
      dataType: "int",
      nullable: true,
      primaryKey: false,
      foreignKey: false,
    });
    expect(ddlTargetOf(column, folder("columns"), "mysql")).toBeNull();
    expect(ddlTargetOf(row(index), group, "mysql")).toBeNull();
  });

  it("has none for unnamed constraints and SQLite's constraints", () => {
    expect(
      ddlTargetOf(row({ ...constraint, name: null }), folder("constraints"), "postgres"),
    ).toBeNull();
    expect(ddlTargetOf(row(constraint), folder("constraints"), "sqlite")).toBeNull();
    expect(ddlTargetOf(row(index), folder("indexes"), "sqlite")).toBeNull();
    expect(
      ddlTargetOf(row({ ...index, constraint: false }), folder("indexes"), "sqlite"),
    ).not.toBeNull();
  });
});

it("inserts stable status rows without counting them as siblings", () => {
  const children = new Map<string, ChildState>();
  const rows = flatten([summary("a"), summary("b")], new Set(["c:a"]), children);
  const loading = displayRows(rows, children);
  expect(loading.entries[1]).toEqual({ key: "status:c:a", level: 2, row: null });
  children.set("c:a", { status: "error", message: "offline" });
  const failed = displayRows(rows, children);
  expect(failed.entries[1]).toMatchObject({ key: "status:c:a", error: "offline" });
  expect(failed.indices.get("c:b")).toBe(2);
  expect(failed.entries[2]).toMatchObject({ position: 2, size: 2 });
});
