import type {
  ConnectionSummary,
  ConstraintInfo,
  ConstraintKind,
  DdlObject,
  FolderKind,
  GroupKind,
  IndexInfo,
  NodeRef,
  RoutineInfo,
  TreeNode,
  TriggerInfo,
} from "../backend";

/** What a row shows: a connection or one of its descendants. */
export type RowItem =
  { type: "connection"; connection: ConnectionSummary } | { type: "node"; node: TreeNode };

/** A visible row of the flattened tree. */
export type Row = {
  key: string;
  parentKey: string | null;
  level: number;
  item: RowItem;
  /** Where to load children from; null for leaves. */
  ref: NodeRef | null;
  expanded: boolean;
  label: string;
  detail: string | null;
};

/** State of a node's children. */
export type ChildState =
  | { status: "loading" }
  | { status: "loaded"; nodes: TreeNode[] }
  | { status: "error"; message: string };

export function connectionKey(id: string): string {
  return `c:${id}`;
}

/** Key of a child node, unique among its siblings and prefixed by its parent. */
export function childKey(parentKey: string, node: TreeNode, index: number): string {
  switch (node.kind) {
    case "sqlFolder":
      return `${parentKey}/sql`;
    case "sqlFile":
      return `${parentKey}/f:${node.name}`;
    case "database":
      return `${parentKey}/db:${node.name}`;
    case "schema":
      return `${parentKey}/s:${node.name}`;
    case "group":
      return `${parentKey}/g:${node.group}`;
    case "relation":
      return `${parentKey}/r:${node.name}`;
    case "routine":
      // PostgreSQL functions are overloaded: the arguments tell them apart.
      return `${parentKey}/fn:${node.name}(${node.arguments})`;
    case "sequence":
      return `${parentKey}/seq:${node.name}`;
    case "folder":
      return `${parentKey}/d:${node.folder}`;
    case "column":
      return `${parentKey}/col:${node.name}`;
    case "index":
      return `${parentKey}/i:${node.name}`;
    case "constraint":
      return `${parentKey}/k:${node.constraintKind}:${node.name ?? index}`;
    case "trigger":
      return `${parentKey}/t:${node.name}`;
    case "message":
      return `${parentKey}/m:${index}`;
  }
}

/** Where a node's children come from (null for leaves). */
export function refOf(node: TreeNode): NodeRef | null {
  switch (node.kind) {
    case "sqlFolder":
      return { kind: "sqlFolder", connectionId: node.connectionId };
    case "database":
      // Only the active database expands: the others are switched to first.
      return node.active
        ? { kind: "database", connectionId: node.connectionId, database: node.name }
        : null;
    case "schema":
      return { kind: "schema", connectionId: node.connectionId, schema: node.name };
    case "group":
      return {
        kind: "group",
        connectionId: node.connectionId,
        schema: node.schema,
        group: node.group,
      };
    case "relation":
      return {
        kind: "relation",
        connectionId: node.connectionId,
        schema: node.schema,
        relation: node.name,
        relationKind: node.relationKind,
        indexable: node.indexable,
      };
    case "folder":
      return {
        kind: "folder",
        connectionId: node.connectionId,
        schema: node.schema,
        relation: node.relation,
        folder: node.folder,
      };
    case "sqlFile":
    case "routine":
    case "sequence":
    case "column":
    case "index":
    case "constraint":
    case "trigger":
    case "message":
      return null;
  }
}

export function labelOf(node: TreeNode): string {
  switch (node.kind) {
    case "sqlFolder":
      return "SQL files";
    case "group":
      return GROUP_LABELS[node.group];
    case "folder":
      return FOLDER_LABELS[node.folder];
    case "message":
      return node.text;
    case "sqlFile":
    case "database":
    case "schema":
    case "relation":
    case "routine":
    case "sequence":
    case "column":
    case "index":
    case "trigger":
      return node.name;
    case "constraint":
      return node.name ?? CONSTRAINT_WORDS[node.constraintKind];
  }
}

const GROUP_LABELS: Record<GroupKind, string> = {
  table: "Tables",
  view: "Views",
  function: "Functions",
  procedure: "Procedures",
  sequence: "Sequences",
};

const FOLDER_LABELS: Record<FolderKind, string> = {
  columns: "Columns",
  indexes: "Indexes",
  constraints: "Constraints",
  triggers: "Triggers",
};

const CONSTRAINT_WORDS: Record<ConstraintKind, string> = {
  primaryKey: "primary key",
  foreignKey: "foreign key",
  unique: "unique",
  check: "check",
  exclusion: "exclude",
};

export function detailOf(node: TreeNode): string | null {
  switch (node.kind) {
    case "sqlFolder":
    case "group":
      return String(node.count);
    case "column":
      return `${node.dataType}${node.nullable ? "" : " not null"}${node.foreignKey ? " · foreign key" : ""}`;
    case "database":
      return node.active ? "active" : null;
    case "schema":
      return node.isDefault ? "default" : null;
    case "relation":
      return node.materialized ? "materialized" : null;
    case "routine":
      return routineDetail(node);
    case "sequence":
      return node.dataType;
    case "trigger":
      return triggerDetail(node);
    case "index":
      return indexDetail(node);
    case "constraint":
      return constraintDetail(node);
    default:
      return null;
  }
}

/** A routine's arguments and result, e.g. `(a integer, b text) → integer`. */
export function routineDetail(routine: RoutineInfo): string {
  const args = `(${routine.arguments})`;
  return routine.result === null || routine.result === "" ? args : `${args} → ${routine.result}`;
}

/** When a trigger fires, e.g. `before insert or update · for each statement · disabled`. */
export function triggerDetail(trigger: TriggerInfo): string {
  const parts = [[trigger.timing, trigger.events.join(" or ")].filter((p) => p !== "").join(" ")];
  if (trigger.statement) {
    parts.push("for each statement");
  }
  if (!trigger.enabled) {
    parts.push("disabled");
  }
  return parts.join(" · ");
}

/** An index's columns and markers, e.g. `lower(name), id · unique · gin · where x > 0`. */
export function indexDetail(index: IndexInfo): string {
  const parts = [index.columns.join(", ")];
  if (index.primaryKey) {
    parts.push("primary key");
  } else if (index.unique) {
    parts.push(index.constraint ? "unique constraint" : "unique");
  }
  if (index.method !== null && index.method !== "btree") {
    parts.push(index.method);
  }
  if (index.partial) {
    parts.push(index.predicate === null ? "partial" : `where ${index.predicate}`);
  }
  return parts.filter((part) => part !== "").join(" · ");
}

/**
 * A constraint's columns, target or condition, e.g. `a, b · unique`,
 * `customer_id → shop.customers(id) · on delete cascade`, `check (price > 0)`.
 * The kind is named only when the label is the constraint's name (otherwise
 * the label is the kind); a foreign key's arrow speaks for itself.
 */
export function constraintDetail(constraint: ConstraintInfo): string {
  const named = constraint.name !== null;
  const word = CONSTRAINT_WORDS[constraint.constraintKind];
  const columns = constraint.columns.join(", ");
  switch (constraint.constraintKind) {
    case "primaryKey":
    case "unique":
      return named ? `${columns} · ${word}` : columns;
    case "foreignKey": {
      const target = constraint.references;
      if (target === null) {
        return columns;
      }
      const table = target.schema === null ? target.table : `${target.schema}.${target.table}`;
      const parts = [
        `${columns} → ${table}${target.columns.length > 0 ? `(${target.columns.join(", ")})` : ""}`,
      ];
      if (target.onDelete !== null) {
        parts.push(`on delete ${target.onDelete}`);
      }
      if (target.onUpdate !== null) {
        parts.push(`on update ${target.onUpdate}`);
      }
      return parts.join(" · ");
    }
    case "check":
    case "exclusion": {
      const definition = constraint.definition ?? "";
      return named ? `${word} ${definition}` : definition;
    }
  }
}

/** Is `key` the given ancestor or one of its descendants? */
export function isWithin(key: string, ancestor: string): boolean {
  return key === ancestor || key.startsWith(`${ancestor}/`);
}

/** The visible rows: connections and the loaded children of expanded nodes. */
export function flatten(
  connections: ConnectionSummary[],
  expanded: ReadonlySet<string>,
  children: ReadonlyMap<string, ChildState>,
): Row[] {
  const rows: Row[] = [];
  const addChildren = (parentKey: string, level: number) => {
    const state = children.get(parentKey);
    if (state?.status !== "loaded") {
      return;
    }
    state.nodes.forEach((node, index) => {
      const key = childKey(parentKey, node, index);
      const ref = refOf(node);
      const isExpanded = ref !== null && expanded.has(key);
      rows.push({
        key,
        parentKey,
        level,
        item: { type: "node", node },
        ref,
        expanded: isExpanded,
        label: labelOf(node),
        detail: detailOf(node),
      });
      if (isExpanded) {
        addChildren(key, level + 1);
      }
    });
  };
  for (const connection of connections) {
    const key = connectionKey(connection.id);
    const usable = connection.configError === null;
    const isExpanded = usable && expanded.has(key);
    rows.push({
      key,
      parentKey: null,
      level: 1,
      item: { type: "connection", connection },
      ref: usable ? { kind: "connection", connectionId: connection.id } : null,
      expanded: isExpanded,
      label: connection.label,
      detail: connection.engine,
    });
    if (isExpanded) {
      addChildren(key, 2);
    }
  }
  return rows;
}

/**
 * The object whose DDL a row shows (decision record 0040), with its
 * connection: tables, views, routines, sequences, indexes, named constraints,
 * triggers. Leaves take their schema (and relation) from their parent row.
 * SQLite keeps constraints, and the indexes it makes for them, in the
 * table's statement: they have none of their own.
 */
export function ddlTargetOf(
  row: Row,
  parent: Row | undefined,
  engine: string | null,
): { connectionId: string; object: DdlObject } | null {
  if (row.item.type !== "node") {
    return null;
  }
  const node = row.item.node;
  if (node.kind === "relation") {
    return {
      connectionId: node.connectionId,
      object: { kind: "relation", schema: node.schema, name: node.name },
    };
  }
  const ref = parent?.ref;
  if (ref?.kind === "group") {
    const { connectionId, schema } = ref;
    if (node.kind === "routine") {
      const { name, routineKind, arguments: args } = node;
      return {
        connectionId,
        object: { kind: "routine", schema, name, routineKind, arguments: args },
      };
    }
    if (node.kind === "sequence") {
      return { connectionId, object: { kind: "sequence", schema, name: node.name } };
    }
    return null;
  }
  if (ref?.kind !== "folder") {
    return null;
  }
  const { connectionId, schema, relation } = ref;
  const sqlite = engine === "sqlite";
  switch (node.kind) {
    case "index":
      return sqlite && node.constraint
        ? null
        : { connectionId, object: { kind: "index", schema, relation, name: node.name } };
    case "constraint":
      return sqlite || node.name === null
        ? null
        : {
            connectionId,
            object: {
              kind: "constraint",
              schema,
              relation,
              name: node.name,
              constraintKind: node.constraintKind,
            },
          };
    case "trigger":
      return { connectionId, object: { kind: "trigger", schema, relation, name: node.name } };
    default:
      return null;
  }
}

type DisplayRow =
  | { key: string; level: number; row: Row; position: number; size: number }
  | { key: string; level: number; row: null; error?: string };

/** Status rows take space but never participate in selection or sibling counts. */
export function displayRows(flat: Row[], children: ReadonlyMap<string, ChildState>) {
  const entries: DisplayRow[] = [];
  const rows: Row[] = [];
  const indices = new Map<string, number>();
  const sizes = new Map<string | null, number>();
  for (const row of flat) {
    const { item, key, level, parentKey } = row;
    // A failed connection can still return SQL files alongside an error message.
    if (item.type === "node" && item.node.kind === "message" && item.node.error) {
      entries.push({ key, level, row: null, error: row.label });
      continue;
    }
    rows.push(row);
    const position = (sizes.get(parentKey) ?? 0) + 1;
    sizes.set(parentKey, position);
    indices.set(key, entries.length);
    entries.push({ key, level, row, position, size: position });
    if (row.expanded) {
      const state = children.get(key);
      if (state?.status !== "loaded") {
        entries.push({
          key: `status:${key}`,
          level: level + 1,
          row: null,
          error: state?.status === "error" ? state.message : undefined,
        });
      }
    }
  }
  for (const entry of entries) {
    if (entry.row) entry.size = sizes.get(entry.row.parentKey) ?? entry.position;
  }
  return { rows, entries, indices };
}
